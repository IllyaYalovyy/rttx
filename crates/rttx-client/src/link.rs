//! A connection to one host that is kept up.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rttx_proto::codec::{Codec, Incoming, Outgoing};
use rttx_proto::ids::PaneId;
use rttx_proto::input::Input;
use rttx_proto::message::{ClientMessage, Error, Event, Request, Response, ServerMessage};
use rttx_proto::{Hello, PROTOCOL_VERSION};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot};
use tokio_util::codec::{FramedRead, FramedWrite};
use uuid::Uuid;

use crate::binary::Binary;
use crate::plan::{Plan, plan};
use crate::target::{NOT_INSTALLED, Target, UNSUPPORTED, prepare};

/// How long reaching a host and hearing from its server may take.
const DIAL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long installing the server on a host may take.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a server gets to make way for its replacement.
const REPLACE_TIMEOUT: Duration = Duration::from_secs(30);
/// Pauses before successive attempts to reconnect; the last one repeats.
const PAUSES: [Duration; 6] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
];
/// How much of what a failed command printed is kept for the user.
const ERROR_TEXT_LIMIT: usize = 2000;

/// Who this client is, as told to servers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Shown to other clients as the holder of this client's panes.
    pub name: String,
    /// The same for every connection of this client.
    pub id: Uuid,
}

/// What a link is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Reaching the host.
    Connecting,
    /// Copying the server to the host, which did not have it.
    Installing,
    /// Replacing an older server on the host with this client's version.
    Updating,
    /// Connected. Carries the server's introduction; a new
    /// [`Hello::id`] means the server restarted since the last connection.
    Online(Hello),
    /// Not connected.
    Offline {
        /// Why, in words for the user.
        reason: String,
        /// When the next attempt starts by itself. `None` when trying again
        /// would not help; [`Link::retry`] still tries.
        retry: Option<Duration>,
    },
}

/// What a link reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkEvent {
    /// The link's state changed.
    State(State),
    /// The server sent an event.
    Server(Event),
}

/// Why a request got no answer from the server.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    /// The link is not connected, or the connection was lost before the
    /// answer came.
    #[error("not connected")]
    Offline,
    /// The server refused.
    #[error(transparent)]
    Server(#[from] Error),
}

/// A connection to the server on one host, re-established when lost.
///
/// Cloning gives another handle to the same connection, which is closed
/// when the last handle is dropped.
#[derive(Clone, Debug)]
pub struct Link {
    commands: mpsc::UnboundedSender<Command>,
}

#[derive(Debug)]
enum Command {
    Request(Request, oneshot::Sender<Result<Response, LinkError>>),
    Send(ClientMessage),
    Retry,
}

impl Link {
    /// Starts connecting to a host, with the server executable at `server`.
    ///
    /// Must be called within a Tokio runtime. What happens to the link
    /// arrives on the returned channel, starting with [`State::Connecting`].
    #[must_use]
    pub fn open(
        target: Target,
        server: PathBuf,
        identity: Identity,
    ) -> (Self, mpsc::UnboundedReceiver<LinkEvent>) {
        let (commands, receiver) = mpsc::unbounded_channel();
        let (events, reports) = mpsc::unbounded_channel();
        let task = Task {
            target,
            server,
            identity,
            commands: receiver,
            events,
        };
        tokio::spawn(task.run());
        (Self { commands }, reports)
    }

    /// Sends a request and returns the future of its answer.
    ///
    /// # Errors
    ///
    /// [`LinkError::Offline`], at once, while the link is not connected:
    /// nothing is queued for later. [`LinkError::Server`] when the server
    /// refuses.
    pub fn request(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<Response, LinkError>> + Send + use<> {
        let (reply, answer) = oneshot::channel();
        let sent = self.commands.send(Command::Request(request, reply));
        async move {
            sent.map_err(|_| LinkError::Offline)?;
            answer.await.unwrap_or(Err(LinkError::Offline))
        }
    }

    /// Sends input to a pane. Dropped while the link is not connected.
    pub fn input(&self, pane: PaneId, input: Input) {
        let _ = self
            .commands
            .send(Command::Send(ClientMessage::Input { pane, input }));
    }

    /// Confirms that a pane's frame update was shown, which lets the server
    /// send the next one.
    pub fn acknowledge(&self, pane: PaneId, seq: u64) {
        let _ = self
            .commands
            .send(Command::Send(ClientMessage::FrameAck { pane, seq }));
    }

    /// Reconnects now instead of after the pause.
    pub fn retry(&self) {
        let _ = self.commands.send(Command::Retry);
    }
}

/// Why a connection ended, or never began.
#[derive(Debug)]
enum End {
    /// Every handle is gone.
    Closed,
    /// Worth another attempt.
    Lost(String),
    /// Not worth another attempt unless something changes.
    Fatal(String),
}

/// Why dialling did not reach a server.
#[derive(Debug)]
enum DialError {
    NotInstalled,
    Unsupported(String),
    Failed(String),
}

/// A running command that speaks the protocol.
struct Wire {
    child: Child,
    reader: FramedRead<ChildStdout, Codec<ClientMessage, ServerMessage>>,
    writer: FramedWrite<ChildStdin, Codec<ClientMessage, ServerMessage>>,
    errors: Errors,
}

/// What a command printed about its troubles, collected while it runs.
#[derive(Clone, Default)]
struct Errors(Arc<Mutex<String>>);

impl Errors {
    fn collect(&self, mut stderr: ChildStderr) {
        let text = Arc::clone(&self.0);
        tokio::spawn(async move {
            let mut chunk = [0; 1024];
            // Read to the end even when nothing more is kept, so that the
            // command never waits for its output to be taken.
            while let Ok(count @ 1..) = stderr.read(&mut chunk).await {
                let mut text = text.lock().unwrap_or_else(PoisonError::into_inner);
                if text.len() < ERROR_TEXT_LIMIT {
                    text.push_str(&String::from_utf8_lossy(&chunk[..count]));
                }
            }
        });
    }

    /// The text so far, given a moment to arrive.
    async fn text(&self) -> String {
        // Not until the stream ends: `ssh` can leave a process behind that
        // keeps it open.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let text = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        text.trim().to_owned()
    }
}

impl Wire {
    /// Why the command ended, in words, with its exit status.
    async fn ending(&mut self) -> (Option<i32>, String) {
        let status = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
        let code = status
            .ok()
            .and_then(Result::ok)
            .and_then(|status| status.code());
        let said = self.errors.text().await;
        let reason = if said.is_empty() {
            "The connection was closed.".to_owned()
        } else {
            said
        };
        (code, reason)
    }
}

/// How waiting for something while offline ended.
enum Waited<T> {
    Done(T),
    /// The user asked to try again now.
    Retry,
    /// Every handle is gone.
    Closed,
}

struct Task {
    target: Target,
    server: PathBuf,
    identity: Identity,
    commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<LinkEvent>,
}

impl Task {
    async fn run(mut self) {
        let mut failures = 0;
        loop {
            self.report(State::Connecting);
            let (commands, events) = (&mut self.commands, &self.events);
            let connecting = connect(&self.target, &self.server, &self.identity, events);
            let end = match meanwhile(commands, connecting).await {
                Waited::Closed => return,
                Waited::Retry => continue,
                Waited::Done(Ok((wire, server))) => {
                    failures = 0;
                    self.report(State::Online(server));
                    self.converse(wire).await
                }
                Waited::Done(Err(end)) => end,
            };
            let (reason, retry) = match end {
                End::Closed => return,
                End::Lost(reason) => {
                    let pause = PAUSES[failures.min(PAUSES.len() - 1)];
                    failures += 1;
                    (reason, Some(pause))
                }
                End::Fatal(reason) => (reason, None),
            };
            tracing::info!(reason, ?retry, "link is offline");
            self.report(State::Offline { reason, retry });
            let pause = async {
                match retry {
                    Some(pause) => tokio::time::sleep(pause).await,
                    None => std::future::pending().await,
                }
            };
            if matches!(meanwhile(&mut self.commands, pause).await, Waited::Closed) {
                return;
            }
        }
    }

    fn report(&self, state: State) {
        let _ = self.events.send(LinkEvent::State(state));
    }

    /// Carries messages both ways until the connection ends.
    async fn converse(&mut self, mut wire: Wire) -> End {
        let mut waiting: HashMap<u32, oneshot::Sender<Result<Response, LinkError>>> =
            HashMap::new();
        let mut requests = 0_u32;
        loop {
            let outgoing = tokio::select! {
                incoming = wire.reader.next() => {
                    match incoming {
                        Some(Ok(Incoming::Message(ServerMessage::Response { id, result }))) => {
                            if let Some(reply) = waiting.remove(&id) {
                                let _ = reply.send(result.map_err(LinkError::Server));
                            }
                        }
                        Some(Ok(Incoming::Message(ServerMessage::Event(event)))) => {
                            if self.events.send(LinkEvent::Server(event)).is_err() {
                                return End::Closed;
                            }
                        }
                        // What a newer server says that this build does not
                        // know is not for it. What it must know, it asked for.
                        Some(Ok(Incoming::Unknown | Incoming::Hello(_) | Incoming::Replace)) => {}
                        Some(Err(error)) => return End::Lost(error.to_string()),
                        None => return End::Lost(wire.ending().await.1),
                    }
                    continue;
                }
                command = self.commands.recv() => match command {
                    None => return End::Closed,
                    Some(Command::Retry) => continue,
                    Some(Command::Send(message)) => message,
                    Some(Command::Request(request, reply)) => {
                        requests = requests.wrapping_add(1);
                        waiting.insert(requests, reply);
                        ClientMessage::request(requests, request)
                    }
                },
            };
            if let Err(error) = wire.writer.send(Outgoing::Message(&outgoing)).await {
                return End::Lost(error.to_string());
            }
        }
    }
}

/// Waits for `work` while answering what cannot be done without a
/// connection.
async fn meanwhile<T>(
    commands: &mut mpsc::UnboundedReceiver<Command>,
    work: impl Future<Output = T>,
) -> Waited<T> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            done = &mut work => return Waited::Done(done),
            command = commands.recv() => match command {
                None => return Waited::Closed,
                Some(Command::Retry) => return Waited::Retry,
                Some(Command::Request(_, reply)) => {
                    let _ = reply.send(Err(LinkError::Offline));
                }
                Some(Command::Send(_)) => {}
            },
        }
    }
}

/// Reaches the server, installing or replacing it first where needed.
async fn connect(
    target: &Target,
    server: &Path,
    identity: &Identity,
    events: &mpsc::UnboundedSender<LinkEvent>,
) -> Result<(Wire, Hello), End> {
    let report = |state| {
        let _ = events.send(LinkEvent::State(state));
    };
    let (binary, contents) = Binary::read(server).await.map_err(|error| {
        End::Fatal(format!(
            "The rttx server at {} cannot be read: {error}",
            server.display()
        ))
    })?;
    let ours = env!("CARGO_PKG_VERSION");
    let mut installed = false;
    let mut replaced = false;
    loop {
        match dial(target, &binary, identity).await {
            Ok((mut wire, hello)) => match plan(ours, &hello) {
                Plan::Proceed => return Ok((wire, hello)),
                Plan::Refuse(reason) => return Err(End::Fatal(reason)),
                Plan::Replace if !replaced => {
                    report(State::Updating);
                    replaced = true;
                    wire.writer
                        .send(Outgoing::Replace)
                        .await
                        .map_err(|error| End::Lost(error.to_string()))?;
                    // The server closes the connection when it has made way.
                    let gone = async { while wire.reader.next().await.is_some() {} };
                    if tokio::time::timeout(REPLACE_TIMEOUT, gone).await.is_err() {
                        return Err(End::Lost("The server did not update in time.".to_owned()));
                    }
                }
                // It stayed as it was. That is fine if it can be talked to.
                Plan::Replace if hello.protocol == PROTOCOL_VERSION => return Ok((wire, hello)),
                Plan::Replace => {
                    return Err(End::Fatal(format!(
                        "The server there (version {}) is too old for this rttx and could not \
                         be updated. Its log may say why.",
                        hello.build
                    )));
                }
            },
            Err(DialError::NotInstalled) if target.installs() && !installed => {
                report(State::Installing);
                installed = true;
                install(target, &binary, &contents)
                    .await
                    .map_err(End::Lost)?;
            }
            Err(DialError::NotInstalled) => {
                return Err(End::Fatal(
                    "The server was installed but is not there.".to_owned(),
                ));
            }
            Err(DialError::Unsupported(reason)) => return Err(End::Fatal(reason)),
            Err(DialError::Failed(reason)) => return Err(End::Lost(reason)),
        }
    }
}

/// Runs the command that reaches the server and exchanges introductions.
async fn dial(
    target: &Target,
    binary: &Binary,
    identity: &Identity,
) -> Result<(Wire, Hello), DialError> {
    let mut command = target.attach(binary);
    let mut child = prepare(&mut command)
        .spawn()
        .map_err(|error| DialError::Failed(format!("Could not start {command:?}: {error}")))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(DialError::Failed("The command has no streams.".to_owned()));
    };
    let errors = Errors::default();
    errors.collect(stderr);
    let mut wire = Wire {
        child,
        reader: FramedRead::new(stdout, Codec::new()),
        writer: FramedWrite::new(stdin, Codec::new()),
        errors,
    };

    let ours = Hello {
        protocol: PROTOCOL_VERSION,
        build: env!("CARGO_PKG_VERSION").to_owned(),
        name: identity.name.clone(),
        id: identity.id,
    };
    let introductions = async {
        // A command that ends at once fails the write; why is told below.
        let _ = wire.writer.send(Outgoing::Hello(&ours)).await;
        wire.reader.next().await
    };
    match tokio::time::timeout(DIAL_TIMEOUT, introductions).await {
        Ok(Some(Ok(Incoming::Hello(hello)))) => Ok((wire, hello)),
        Ok(Some(Ok(_))) => Err(DialError::Failed(
            "The server did not introduce itself.".to_owned(),
        )),
        Ok(Some(Err(error))) => Err(DialError::Failed(format!("Not an rttx server: {error}"))),
        Ok(None) => match wire.ending().await {
            (Some(NOT_INSTALLED), _) => Err(DialError::NotInstalled),
            (Some(UNSUPPORTED), reason) => Err(DialError::Unsupported(reason)),
            (_, reason) => Err(DialError::Failed(reason)),
        },
        Err(_) => Err(DialError::Failed(
            "The host did not answer in time.".to_owned(),
        )),
    }
}

/// Copies the server executable to the host.
async fn install(target: &Target, binary: &Binary, contents: &[u8]) -> Result<(), String> {
    let mut command = target.install(binary);
    let mut child = prepare(&mut command)
        .spawn()
        .map_err(|error| format!("Could not start {command:?}: {error}"))?;
    let (Some(mut stdin), Some(stderr)) = (child.stdin.take(), child.stderr.take()) else {
        return Err("The command has no streams.".to_owned());
    };
    let errors = Errors::default();
    errors.collect(stderr);
    let copy = async {
        // A failed write shows in the command's exit status.
        let _ = stdin.write_all(contents).await;
        drop(stdin);
        child.wait().await
    };
    match tokio::time::timeout(INSTALL_TIMEOUT, copy).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(_) => {
            let said = errors.text().await;
            Err(format!(
                "The server could not be installed on the host. {said}"
            ))
        }
        Err(_) => Err("Installing the server on the host took too long.".to_owned()),
    }
}
