//! One client connection.

use std::rc::Rc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rttx_proto::codec::{Codec, Incoming, Outgoing};
use rttx_proto::ids::{ClientId, PaneId};
use rttx_proto::message::{
    ClientInfo, ClientMessage, Error, Request, Response, ServerInfo, ServerMessage,
};
use rttx_proto::{Hello, PROTOCOL_VERSION};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio_util::codec::{FramedRead, FramedWrite};

use super::pane::{self, Command};
use super::{Shared, Stop, rerun};

/// How long a new connection gets to introduce itself.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Serves a connection until it closes.
pub(crate) async fn serve(shared: Rc<Shared>, stream: UnixStream) {
    let peer = stream.peer_cred().ok().and_then(|peer| peer.pid());
    let (reading, writing) = stream.into_split();
    let mut source = FramedRead::new(reading, Codec::<ServerMessage, ClientMessage>::new());
    let mut sink = FramedWrite::new(writing, Codec::<ServerMessage, ClientMessage>::new());

    let Ok(Some(Ok(Incoming::Hello(hello)))) =
        tokio::time::timeout(HELLO_TIMEOUT, source.next()).await
    else {
        return;
    };
    let ours = Hello {
        protocol: PROTOCOL_VERSION,
        build: env!("CARGO_PKG_VERSION").to_owned(),
        name: hostname(),
        id: uuid(&shared),
    };
    if sink.send(Outgoing::Hello(&ours)).await.is_err() {
        return;
    }
    // A client of another generation has learnt ours. All it can do now is
    // ask to have this server replaced by its own version.
    if hello.protocol != PROTOCOL_VERSION {
        let next = tokio::time::timeout(HELLO_TIMEOUT, source.next()).await;
        if matches!(next, Ok(Some(Ok(Incoming::Replace)))) {
            replace(&shared, peer);
        }
        return;
    }

    let client = ClientInfo {
        id: ClientId::from_uuid(hello.id),
        name: hello.name,
    };
    let (messages, mut outgoing) = mpsc::unbounded_channel();
    let serial = shared.join(client.id, messages);
    tracing::info!(client = %client.id, name = client.name, build = hello.build, "client connected");
    let writer = tokio::task::spawn_local(async move {
        while let Some(message) = outgoing.recv().await {
            if sink.send(Outgoing::Message(&message)).await.is_err() {
                break;
            }
        }
    });

    loop {
        let message = match source.next().await {
            Some(Ok(Incoming::Message(message))) => message,
            Some(Ok(Incoming::Replace)) => {
                replace(&shared, peer);
                continue;
            }
            // A newer client said something this build does not know. What
            // it needs an answer to, it asks as a request.
            Some(Ok(Incoming::Unknown)) => {
                tracing::debug!(client = %client.id, "ignored a message of a kind unknown here");
                continue;
            }
            Some(Ok(Incoming::Hello(_))) => continue,
            Some(Err(error)) => {
                tracing::warn!(client = %client.id, %error, "dropping a client that makes no sense");
                break;
            }
            None => break,
        };
        match message {
            ClientMessage::Request { id, request } => {
                let result = match request {
                    Some(request) => answer(&shared, &client, request).await,
                    None => Err(Error::Unsupported),
                };
                shared.send(client.id, ServerMessage::Response { id, result });
            }
            ClientMessage::Input { pane, input } => {
                tell(
                    &shared,
                    pane,
                    Command::Input {
                        client: client.id,
                        input,
                    },
                );
            }
            ClientMessage::FrameAck { pane, seq } => {
                tell(
                    &shared,
                    pane,
                    Command::Ack {
                        client: client.id,
                        seq,
                    },
                );
            }
        }
    }

    tracing::info!(client = %client.id, "client disconnected");
    shared.leave(client.id, serial);
    writer.abort();
}

/// Restarts the server from the executable of the process at the other end
/// of the connection, which is the `attach` of the client's version.
fn replace(shared: &Shared, peer: Option<i32>) {
    let executable = peer
        .ok_or_else(|| std::io::Error::other("the peer is unknown"))
        .and_then(|pid| std::fs::read_link(format!("/proc/{pid}/exe")))
        .and_then(|path| {
            if path.is_file() {
                Ok(path)
            } else {
                Err(std::io::ErrorKind::NotFound.into())
            }
        });
    match executable {
        Ok(executable) => {
            tracing::info!(?executable, "replacing the server");
            shared.request_stop(Stop::Upgrade(executable));
        }
        Err(error) => tracing::warn!(%error, "cannot tell what to replace the server with"),
    }
}

fn tell(shared: &Shared, pane: PaneId, command: Command) {
    if let Some(commands) = shared.pane(pane) {
        let _ = commands.send(command);
    }
}

/// Sends a pane a command that carries a reply slot, and waits for the reply.
async fn ask<T>(
    shared: &Shared,
    pane: PaneId,
    command: impl FnOnce(oneshot::Sender<T>) -> Command,
) -> Result<T, Error> {
    let (reply, answer) = oneshot::channel();
    let commands = shared.pane(pane).ok_or(Error::NoSuchPane)?;
    commands
        .send(command(reply))
        .map_err(|_| Error::NoSuchPane)?;
    answer.await.map_err(|_| Error::NoSuchPane)
}

async fn answer(
    shared: &Rc<Shared>,
    client: &ClientInfo,
    request: Request,
) -> Result<Response, Error> {
    let id = client.id;
    match request {
        Request::ListPanes => Ok(Response::Panes(shared.infos())),
        Request::CreatePane(spec) => pane::create(shared, spec)
            .await
            .map_err(|_| Error::Internal("the pane went away".to_owned()))?
            .map(Response::Pane),
        Request::ClosePane { pane } => {
            let commands = shared.pane(pane).ok_or(Error::NoSuchPane)?;
            let _ = commands.send(Command::Close);
            Ok(Response::Done)
        }
        Request::Attach {
            pane,
            size,
            palette,
            takeover,
        } => {
            let client = client.clone();
            ask(shared, pane, |reply| Command::Attach {
                client,
                size,
                palette,
                takeover,
                reply,
            })
            .await?
            .map(Response::Pane)
        }
        Request::Detach { pane } => ask(shared, pane, |reply| Command::Detach {
            client: id,
            reply: Some(reply),
        })
        .await?
        .map(|()| Response::Done),
        Request::RenamePane { pane, name } => {
            let commands = shared.pane(pane).ok_or(Error::NoSuchPane)?;
            let _ = commands.send(Command::Rename { name });
            Ok(Response::Done)
        }
        Request::RespawnPane { pane } => ask(shared, pane, |reply| Command::Respawn { reply })
            .await?
            .map(|()| Response::Done),
        Request::CopySelection { pane } => ask(shared, pane, |reply| Command::CopySelection {
            client: id,
            reply,
        })
        .await?
        .map(Response::Text),
        Request::Search { pane, query } => ask(shared, pane, |reply| Command::Search {
            client: id,
            query,
            reply,
        })
        .await?
        .map(Response::Found),
        Request::ServerInfo => Ok(Response::Server(ServerInfo {
            build: env!("CARGO_PKG_VERSION").to_owned(),
            hostname: hostname(),
            pid: std::process::id(),
            started_ms: shared.started_ms,
            state_dir: shared.paths.state.to_string_lossy().into_owned(),
        })),
        Request::GetConfig => Ok(Response::Config(shared.config().told())),
        Request::SetConfig(config) => {
            config
                .rerun_rules
                .iter()
                .flatten()
                .try_for_each(rerun::check)
                .map_err(Error::Invalid)?;
            shared
                .set_config(config)
                .map_err(|error| Error::Internal(error.to_string()))?;
            Ok(Response::Done)
        }
        Request::Shutdown { kill_panes } => {
            shared.request_stop(Stop::Shutdown { kill_panes });
            Ok(Response::Done)
        }
    }
}

/// Name of this host.
pub(crate) fn hostname() -> String {
    rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned()
}

/// Identifies this run of the worker: it changes when the worker restarts.
fn uuid(shared: &Shared) -> uuid::Uuid {
    uuid::Uuid::from_u64_pair(shared.started_ms, u64::from(std::process::id()))
}
