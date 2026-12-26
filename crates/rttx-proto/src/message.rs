//! Messages exchanged between a client and a server.
//!
//! A connection starts with one [`crate::Hello`] in each direction, which
//! is not one of these messages and never changes. After that the client
//! sends [`Request`]s, each answered by exactly one [`Response`] or
//! [`Error`], plus unacknowledged [`ClientMessage::Input`] for attached panes.
//! The server pushes [`Event`]s at any time.
//!
//! These messages grow by the rules of [`crate::cbor`]: a build reads what
//! an older and what a newer one writes.
//!
//! Ownership model: a server lists **all** its panes to **every** connected
//! client. A pane is attached to at most one client at a time; any client may
//! take it over, which detaches the previous one. The server knows nothing
//! about tabs or layouts: those belong to each client.

use minicbor::{Decode, Encode};
use serde::{Deserialize, Serialize};

use crate::cbor::is_default;
use crate::ids::{ClientId, PaneId};
use crate::input::Input;
use crate::screen::{FrameUpdate, Palette, Size};

/// Everything a client can send after its hello.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub enum ClientMessage {
    /// A call that the server answers with [`ServerMessage::Response`].
    #[n(0)]
    Request {
        /// Chosen by the client and echoed in the response.
        #[n(0)]
        id: u32,
        /// The call. None stands for a call this build does not know,
        /// which a server answers with [`Error::Unsupported`]; a client
        /// never sends none.
        #[n(1)]
        request: Option<Request>,
    },
    /// Input for a pane this client is attached to. Not acknowledged; input
    /// for a pane held by someone else is dropped.
    #[n(1)]
    Input {
        /// Target pane.
        #[n(0)]
        pane: PaneId,
        /// The event.
        #[n(1)]
        input: Input,
    },
    /// The client has painted the frame update with this sequence number.
    ///
    /// The server sends a pane's next update only after the previous one is
    /// acknowledged, so a slow link coalesces output instead of queueing it.
    #[n(2)]
    FrameAck {
        /// Pane the update belonged to.
        #[n(0)]
        pane: PaneId,
        /// [`FrameUpdate::seq`] of the painted update.
        #[n(1)]
        seq: u64,
    },
}

impl ClientMessage {
    /// A call of the server.
    #[must_use]
    pub const fn request(id: u32, request: Request) -> Self {
        Self::Request {
            id,
            request: Some(request),
        }
    }
}

/// Everything a server can send after its hello.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub enum ServerMessage {
    /// Outcome of the request with the same `id`.
    #[n(0)]
    Response {
        /// Echo of [`ClientMessage::Request::id`].
        #[n(0)]
        id: u32,
        /// The outcome.
        #[n(1)]
        #[cbor(with = "outcome")]
        result: Result<Response, Error>,
    },
    /// Something happened that the client did not ask for.
    #[n(1)]
    Event(#[n(0)] Event),
}

/// How the outcome of a request is written: as a struct with either an
/// answer or an error in it.
mod outcome {
    use minicbor::encode::Write;
    use minicbor::{Decode, Decoder, Encode, Encoder};

    use super::{Error, Response};

    #[derive(Encode, Decode)]
    #[cbor(map)]
    struct Outcome {
        #[n(0)]
        answer: Option<Response>,
        #[n(1)]
        error: Option<Error>,
    }

    pub(super) fn encode<C, W: Write>(
        result: &Result<Response, Error>,
        encoder: &mut Encoder<W>,
        context: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        let (answer, error) = match result.clone() {
            Ok(answer) => (Some(answer), None),
            Err(error) => (None, Some(error)),
        };
        Outcome { answer, error }.encode(encoder, context)
    }

    pub(super) fn decode<C>(
        decoder: &mut Decoder<'_>,
        context: &mut C,
    ) -> Result<Result<Response, Error>, minicbor::decode::Error> {
        let outcome = Outcome::decode(decoder, context)?;
        Ok(match (outcome.answer, outcome.error) {
            (Some(answer), None) => Ok(answer),
            (_, Some(error)) => Err(error),
            // An answer or an error of a kind this build does not know.
            (None, None) => Err(Error::Unknown),
        })
    }
}

/// A call from client to server.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub enum Request {
    /// Lists every pane on the server. Answer: [`Response::Panes`].
    #[n(0)]
    ListPanes,
    /// Starts a new pane. Answer: [`Response::Pane`].
    #[n(1)]
    CreatePane(#[n(0)] PaneSpec),
    /// Ends the pane's program and deletes its state. Answer: [`Response::Done`].
    #[n(2)]
    ClosePane {
        /// Pane to close.
        #[n(0)]
        pane: PaneId,
    },
    /// Starts receiving frames for a pane and gains the right to send it
    /// input. Answer: [`Response::Done`], followed by a full frame event.
    #[n(3)]
    Attach {
        /// Pane to attach.
        #[n(0)]
        pane: PaneId,
        /// Grid size of the client's view; the pane is resized to it. A
        /// client that has not laid the pane out yet sends none, and the
        /// pane keeps the size it has.
        #[n(1)]
        size: Option<Size>,
        /// The client's theme colours, for programs that query them.
        #[n(2)]
        #[cbor(default)]
        palette: Palette,
        /// Detach the current holder if there is one. Without it, attaching a
        /// held pane fails with [`Error::Held`].
        #[n(3)]
        #[cbor(default)]
        takeover: bool,
    },
    /// Stops receiving frames for a pane. Answer: [`Response::Done`].
    #[n(4)]
    Detach {
        /// Pane to detach.
        #[n(0)]
        pane: PaneId,
    },
    /// Sets or clears the pane's user-chosen name. Answer: [`Response::Done`].
    #[n(5)]
    RenamePane {
        /// Pane to rename.
        #[n(0)]
        pane: PaneId,
        /// New name; `None` returns to the program-supplied title.
        #[n(1)]
        name: Option<String>,
    },
    /// Starts a fresh shell in a pane whose program has exited or failed to
    /// start, keeping its scrollback. Answer: [`Response::Done`].
    #[n(6)]
    RespawnPane {
        /// Pane to restart.
        #[n(0)]
        pane: PaneId,
    },
    /// Returns the selected text. Answer: [`Response::Text`].
    #[n(7)]
    CopySelection {
        /// Pane whose selection to read.
        #[n(0)]
        pane: PaneId,
    },
    /// Finds text in the pane and scrolls the match into view; the matches
    /// appear in subsequent frames. Answer: [`Response::Found`].
    #[n(8)]
    Search {
        /// Pane to search.
        #[n(0)]
        pane: PaneId,
        /// What to find; `None` ends the search and clears the highlights.
        #[n(1)]
        query: Option<SearchQuery>,
    },
    /// Describes the server. Answer: [`Response::Server`].
    #[n(9)]
    ServerInfo,
    /// Reads the server's settings. Answer: [`Response::Config`].
    #[n(10)]
    GetConfig,
    /// Replaces the server's settings. Answer: [`Response::Done`].
    #[n(11)]
    SetConfig(#[n(0)] ServerConfig),
    /// Stops the server. Answer: [`Response::Done`], then the connection closes.
    #[n(12)]
    Shutdown {
        /// Close every pane for good. Otherwise the panes are saved: their
        /// programs end with the server, and the next start restores them as
        /// it does after a reboot.
        #[n(0)]
        #[cbor(default)]
        kill_panes: bool,
    },
}

/// A successful answer to a [`Request`].
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub enum Response {
    /// The request was carried out and has nothing to return.
    #[n(0)]
    Done,
    /// One pane.
    #[n(1)]
    Pane(#[n(0)] PaneInfo),
    /// All panes.
    #[n(2)]
    Panes(#[n(0)] Vec<PaneInfo>),
    /// Text, or `None` when there was nothing to return.
    #[n(3)]
    Text(#[n(0)] Option<String>),
    /// Whether a search found a match.
    #[n(4)]
    Found(#[n(0)] bool),
    /// Description of the server.
    #[n(5)]
    Server(#[n(0)] ServerInfo),
    /// The server's settings.
    #[n(6)]
    Config(#[n(0)] ServerConfig),
}

/// Why a [`Request`] failed.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode, thiserror::Error)]
#[cbor(map)]
pub enum Error {
    /// The pane does not exist (any more).
    #[error("no such pane")]
    #[n(0)]
    NoSuchPane,
    /// Another client is attached and takeover was not requested.
    #[error("pane is in use by {}", .0.name)]
    #[n(1)]
    Held(#[n(0)] ClientInfo),
    /// The request needs the pane to be attached to this client.
    #[error("pane is not attached to this client")]
    #[n(2)]
    NotAttached,
    /// The pane's program could not be started.
    #[error("could not start the program: {0}")]
    #[n(3)]
    Spawn(#[n(0)] String),
    /// The request is not valid in the pane's current state.
    #[error("{0}")]
    #[n(4)]
    Invalid(#[n(0)] String),
    /// The server failed in a way the client cannot influence.
    #[error("server error: {0}")]
    #[n(5)]
    Internal(#[n(0)] String),
    /// The server does not know the request: it is older than the client.
    #[error("the server is too old to do that")]
    #[n(6)]
    Unsupported,
    /// The server answered with something this build does not know: it is
    /// newer than the client. Never sent.
    #[error("the server gave an answer that this version of rttx does not understand")]
    #[n(7)]
    Unknown,
}

/// A message the server sends on its own initiative.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub enum Event {
    /// A pane was created, by any client.
    #[n(0)]
    PaneAdded(#[n(0)] PaneInfo),
    /// Something in a pane's description changed.
    #[n(1)]
    PaneChanged(#[n(0)] PaneInfo),
    /// A pane was closed, by any client.
    #[n(2)]
    PaneRemoved(#[n(0)] PaneId),
    /// New content for a pane this client is attached to.
    #[n(3)]
    Frame {
        /// The pane.
        #[n(0)]
        pane: PaneId,
        /// The change since the previous update.
        #[n(1)]
        update: FrameUpdate,
    },
    /// This client is no longer attached to a pane it did not detach itself.
    #[n(4)]
    Detached {
        /// The pane.
        #[n(0)]
        pane: PaneId,
        /// Why; none stands for a reason this build does not know.
        #[n(1)]
        reason: Option<DetachReason>,
    },
    /// The program in a pane asked to put text on the clipboard.
    #[n(5)]
    Clipboard {
        /// The pane.
        #[n(0)]
        pane: PaneId,
        /// The text.
        #[n(1)]
        text: String,
    },
    /// The program in a pane rang the bell.
    #[n(6)]
    Bell(#[n(0)] PaneId),
    /// The program in a pane posted a desktop notification.
    #[n(7)]
    Notification {
        /// The pane.
        #[n(0)]
        pane: PaneId,
        /// Summary line; may be empty.
        #[n(1)]
        title: String,
        /// Message text.
        #[n(2)]
        body: String,
    },
    /// The server is about to close this connection. None stands for a
    /// reason this build does not know.
    #[n(8)]
    Stopping(#[n(0)] Option<StopReason>),
}

/// Why a client lost a pane.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub enum DetachReason {
    /// Another client took the pane over.
    #[n(0)]
    TakenOver(#[n(0)] ClientInfo),
    /// The pane was closed.
    #[n(1)]
    Closed,
}

/// Why the server is closing the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub enum StopReason {
    /// The server is being replaced; panes keep running. Reconnect.
    #[n(0)]
    Upgrade,
    /// The server was asked to stop.
    #[n(1)]
    Shutdown,
}

/// A connected client, as other clients see it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct ClientInfo {
    /// The client's identifier.
    #[n(0)]
    pub id: ClientId,
    /// Host name the client reported.
    #[n(1)]
    #[cbor(default, skip_if = "is_default")]
    pub name: String,
}

/// What to run in a new pane.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PaneSpec {
    /// Working directory; the user's home directory when absent or unusable.
    #[n(0)]
    pub cwd: Option<String>,
    /// Program and arguments; the user's login shell when absent.
    #[n(1)]
    pub command: Option<Vec<String>>,
    /// Environment variables to set on top of the server's defaults.
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    pub env: Vec<(String, String)>,
    /// Initial grid size.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub size: Size,
    /// User-chosen name.
    #[n(4)]
    pub name: Option<String>,
    /// Start in the working directory of this pane, if it is still known.
    /// Takes precedence over `cwd`.
    #[n(5)]
    pub like: Option<PaneId>,
}

/// Life-cycle state of a pane's program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Encode, Decode)]
#[cbor(map)]
pub enum PaneStatus {
    /// The program is running.
    #[n(0)]
    Running {
        /// Process identifier on the server's host.
        #[n(0)]
        #[cbor(default)]
        #[serde(default)]
        pid: u32,
    },
    /// The program ended. The pane keeps its scrollback until it is closed.
    #[n(1)]
    Exited {
        /// Exit code, when the program exited on its own.
        #[n(0)]
        code: Option<i32>,
        /// Signal number, when a signal ended it.
        #[n(1)]
        signal: Option<i32>,
    },
    /// The program could not be started.
    #[n(2)]
    Failed(#[n(0)] String),
}

/// Description of a pane, sent to every client.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PaneInfo {
    /// The pane's identifier.
    #[n(0)]
    pub id: PaneId,
    /// User-chosen name, if any.
    #[n(1)]
    pub name: Option<String>,
    /// Title set by the program, or empty.
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    pub title: String,
    /// Working directory of the shell, when known.
    #[n(3)]
    pub cwd: Option<String>,
    /// Command line the shell is currently running, when shell integration
    /// reports it. `None` at a prompt.
    #[n(4)]
    pub command: Option<String>,
    /// Life-cycle state; none stands for one this build does not know.
    #[n(5)]
    pub status: Option<PaneStatus>,
    /// Current grid size.
    #[n(6)]
    #[cbor(default, skip_if = "is_default")]
    pub size: Size,
    /// Client attached to the pane, if any.
    #[n(7)]
    pub holder: Option<ClientInfo>,
    /// Creation time, in milliseconds since the Unix epoch.
    #[n(8)]
    #[cbor(default, skip_if = "is_default")]
    pub created_ms: u64,
    /// The pane rang the bell or posted a notification while unattached.
    #[n(9)]
    #[cbor(default, skip_if = "is_default")]
    pub attention: bool,
    /// The program wrote to the terminal a moment ago, and not as an echo
    /// of what was typed.
    #[n(10)]
    #[cbor(default, skip_if = "is_default")]
    pub busy: bool,
}

/// Parameters of a search.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct SearchQuery {
    /// Text or regular expression to find.
    #[n(0)]
    pub pattern: String,
    /// Treat `pattern` as a regular expression instead of literal text.
    #[n(1)]
    #[cbor(default, skip_if = "is_default")]
    pub regex: bool,
    /// Match letter case exactly.
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    pub case_sensitive: bool,
    /// Search towards older output; otherwise towards newer output.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub backwards: bool,
}

/// Description of a server.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ServerInfo {
    /// Build of the server.
    #[n(0)]
    #[cbor(default, skip_if = "is_default")]
    pub build: String,
    /// Host name.
    #[n(1)]
    #[cbor(default, skip_if = "is_default")]
    pub hostname: String,
    /// Process identifier of the server.
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    pub pid: u32,
    /// Start time of this server process, in milliseconds since the Unix epoch.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub started_ms: u64,
    /// Directory holding the server's durable state.
    #[n(4)]
    #[cbor(default, skip_if = "is_default")]
    pub state_dir: String,
}

/// Settings a server keeps for all its panes.
///
/// They live on the server because they apply when no client is connected,
/// for example when panes are restored after a reboot.
///
/// In [`Request::SetConfig`] these are the settings to change: what is
/// none stays as it is, and so do the settings a newer server has that the
/// client knows nothing of. In [`Response::Config`] they are all set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ServerConfig {
    /// Lines of scrollback kept per pane.
    #[n(0)]
    pub scrollback_lines: Option<u32>,
    /// Commands to start again in a pane restored after its program was lost
    /// to a reboot. The first matching rule wins.
    #[n(1)]
    pub rerun_rules: Option<Vec<RerunRule>>,
}

/// Restarts an interrupted command when a pane is restored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Encode, Decode)]
#[cbor(map)]
pub struct RerunRule {
    /// Regular expression matched against the interrupted command line.
    #[n(0)]
    pub pattern: String,
    /// Command to run instead. `$0` stands for the whole interrupted command
    /// line and `$1`, `$2`, … for capture groups of `pattern`.
    #[n(1)]
    pub command: String,
}
