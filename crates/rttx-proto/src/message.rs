//! Messages exchanged between a client and a server.
//!
//! A connection starts with one [`Hello`] in each direction. After that the
//! client sends [`Request`]s, each answered by exactly one [`Response`] or
//! [`Error`], plus unacknowledged [`ClientMessage::Input`] for attached panes.
//! The server pushes [`Event`]s at any time.
//!
//! Ownership model: a server lists **all** its panes to **every** connected
//! client. A pane is attached to at most one client at a time; any client may
//! take it over, which detaches the previous one. The server knows nothing
//! about tabs or layouts: those belong to each client.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ids::{ClientId, PaneId};
use crate::input::Input;
use crate::screen::{FrameUpdate, Palette, Size};

/// First message in each direction.
///
/// **Its layout is frozen.** A peer of any version must be able to decode it
/// far enough to compare `protocol`, so fields can never be added, removed or
/// reordered. Everything else about a peer travels in later messages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Always [`crate::MAGIC`].
    pub magic: [u8; 4],
    /// The sender's [`crate::PROTOCOL_VERSION`].
    pub protocol: u32,
    /// Human-readable build of the sender, for messages and logs.
    pub build: String,
    /// Host name of the sender, shown to other clients as a pane's holder.
    pub name: String,
    /// The client's [`ClientId`], or an identifier of this server run.
    pub id: Uuid,
}

/// Everything a client can send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMessage {
    /// Opens the connection. Must stay the first variant, see [`Hello`].
    Hello(Hello),
    /// Asks the server to become the version the client came with: the one
    /// of the `rttx-server attach` that carries this connection. Every
    /// pane's program keeps running. No answer; the connection closes, and
    /// the next one reaches the new server.
    ///
    /// Like [`Hello`], this is understood by every version, so that a newer
    /// client can replace an older server: it must stay the second variant
    /// and never gain fields. It is the one message a server accepts from a
    /// client whose protocol differs from its own.
    Replace,
    /// A call that the server answers with [`ServerMessage::Response`].
    Request {
        /// Chosen by the client and echoed in the response.
        id: u32,
        /// The call.
        request: Request,
    },
    /// Input for a pane this client is attached to. Not acknowledged; input
    /// for a pane held by someone else is dropped.
    Input {
        /// Target pane.
        pane: PaneId,
        /// The event.
        input: Input,
    },
    /// The client has painted the frame update with this sequence number.
    ///
    /// The server sends a pane's next update only after the previous one is
    /// acknowledged, so a slow link coalesces output instead of queueing it.
    FrameAck {
        /// Pane the update belonged to.
        pane: PaneId,
        /// [`FrameUpdate::seq`] of the painted update.
        seq: u64,
    },
}

/// Everything a server can send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMessage {
    /// Answers the client's hello. Must stay the first variant, see [`Hello`].
    Hello(Hello),
    /// Outcome of the request with the same `id`.
    Response {
        /// Echo of [`ClientMessage::Request::id`].
        id: u32,
        /// The outcome.
        result: Result<Response, Error>,
    },
    /// Something happened that the client did not ask for.
    Event(Event),
}

/// A call from client to server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    /// Lists every pane on the server. Answer: [`Response::Panes`].
    ListPanes,
    /// Starts a new pane. Answer: [`Response::Pane`].
    CreatePane(PaneSpec),
    /// Ends the pane's program and deletes its state. Answer: [`Response::Done`].
    ClosePane {
        /// Pane to close.
        pane: PaneId,
    },
    /// Starts receiving frames for a pane and gains the right to send it
    /// input. Answer: [`Response::Done`], followed by a full frame event.
    Attach {
        /// Pane to attach.
        pane: PaneId,
        /// Grid size of the client's view; the pane is resized to it. A
        /// client that has not laid the pane out yet sends none, and the
        /// pane keeps the size it has.
        size: Option<Size>,
        /// The client's theme colours, for programs that query them.
        palette: Palette,
        /// Detach the current holder if there is one. Without it, attaching a
        /// held pane fails with [`Error::Held`].
        takeover: bool,
    },
    /// Stops receiving frames for a pane. Answer: [`Response::Done`].
    Detach {
        /// Pane to detach.
        pane: PaneId,
    },
    /// Sets or clears the pane's user-chosen name. Answer: [`Response::Done`].
    RenamePane {
        /// Pane to rename.
        pane: PaneId,
        /// New name; `None` returns to the program-supplied title.
        name: Option<String>,
    },
    /// Starts a fresh shell in a pane whose program has exited or failed to
    /// start, keeping its scrollback. Answer: [`Response::Done`].
    RespawnPane {
        /// Pane to restart.
        pane: PaneId,
    },
    /// Returns the selected text. Answer: [`Response::Text`].
    CopySelection {
        /// Pane whose selection to read.
        pane: PaneId,
    },
    /// Finds text in the pane and scrolls the match into view; the matches
    /// appear in subsequent frames. Answer: [`Response::Found`].
    Search {
        /// Pane to search.
        pane: PaneId,
        /// What to find; `None` ends the search and clears the highlights.
        query: Option<SearchQuery>,
    },
    /// Describes the server. Answer: [`Response::Server`].
    ServerInfo,
    /// Reads the server's settings. Answer: [`Response::Config`].
    GetConfig,
    /// Replaces the server's settings. Answer: [`Response::Done`].
    SetConfig(ServerConfig),
    /// Stops the server. Answer: [`Response::Done`], then the connection closes.
    Shutdown {
        /// Close every pane for good. Otherwise the panes are saved: their
        /// programs end with the server, and the next start restores them as
        /// it does after a reboot.
        kill_panes: bool,
    },
}

/// A successful answer to a [`Request`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    /// The request was carried out and has nothing to return.
    Done,
    /// One pane.
    Pane(PaneInfo),
    /// All panes.
    Panes(Vec<PaneInfo>),
    /// Text, or `None` when there was nothing to return.
    Text(Option<String>),
    /// Whether a search found a match.
    Found(bool),
    /// Description of the server.
    Server(ServerInfo),
    /// The server's settings.
    Config(ServerConfig),
}

/// Why a [`Request`] failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum Error {
    /// The pane does not exist (any more).
    #[error("no such pane")]
    NoSuchPane,
    /// Another client is attached and takeover was not requested.
    #[error("pane is in use by {}", .0.name)]
    Held(ClientInfo),
    /// The request needs the pane to be attached to this client.
    #[error("pane is not attached to this client")]
    NotAttached,
    /// The pane's program could not be started.
    #[error("could not start the program: {0}")]
    Spawn(String),
    /// The request is not valid in the pane's current state.
    #[error("{0}")]
    Invalid(String),
    /// The server failed in a way the client cannot influence.
    #[error("server error: {0}")]
    Internal(String),
}

/// A message the server sends on its own initiative.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// A pane was created, by any client.
    PaneAdded(PaneInfo),
    /// Something in a pane's description changed.
    PaneChanged(PaneInfo),
    /// A pane was closed, by any client.
    PaneRemoved(PaneId),
    /// New content for a pane this client is attached to.
    Frame {
        /// The pane.
        pane: PaneId,
        /// The change since the previous update.
        update: FrameUpdate,
    },
    /// This client is no longer attached to a pane it did not detach itself.
    Detached {
        /// The pane.
        pane: PaneId,
        /// Why.
        reason: DetachReason,
    },
    /// The program in a pane asked to put text on the clipboard.
    Clipboard {
        /// The pane.
        pane: PaneId,
        /// The text.
        text: String,
    },
    /// The program in a pane rang the bell.
    Bell(PaneId),
    /// The program in a pane posted a desktop notification.
    Notification {
        /// The pane.
        pane: PaneId,
        /// Summary line; may be empty.
        title: String,
        /// Message text.
        body: String,
    },
    /// The server is about to close this connection.
    Stopping(StopReason),
}

/// Why a client lost a pane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetachReason {
    /// Another client took the pane over.
    TakenOver(ClientInfo),
    /// The pane was closed.
    Closed,
}

/// Why the server is closing the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    /// The server is being replaced; panes keep running. Reconnect.
    Upgrade,
    /// The server was asked to stop.
    Shutdown,
}

/// A connected client, as other clients see it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClientInfo {
    /// The client's identifier.
    pub id: ClientId,
    /// Host name the client reported.
    pub name: String,
}

/// What to run in a new pane.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneSpec {
    /// Working directory; the user's home directory when absent or unusable.
    pub cwd: Option<String>,
    /// Program and arguments; the user's login shell when absent.
    pub command: Option<Vec<String>>,
    /// Environment variables to set on top of the server's defaults.
    pub env: Vec<(String, String)>,
    /// Initial grid size.
    pub size: Size,
    /// User-chosen name.
    pub name: Option<String>,
    /// Start in the working directory of this pane, if it is still known.
    /// Takes precedence over `cwd`.
    pub like: Option<PaneId>,
}

/// Life-cycle state of a pane's program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaneStatus {
    /// The program is running.
    Running {
        /// Process identifier on the server's host.
        pid: u32,
    },
    /// The program ended. The pane keeps its scrollback until it is closed.
    Exited {
        /// Exit code, when the program exited on its own.
        code: Option<i32>,
        /// Signal number, when a signal ended it.
        signal: Option<i32>,
    },
    /// The program could not be started.
    Failed(String),
}

/// Description of a pane, sent to every client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneInfo {
    /// The pane's identifier.
    pub id: PaneId,
    /// User-chosen name, if any.
    pub name: Option<String>,
    /// Title set by the program, or empty.
    pub title: String,
    /// Working directory of the shell, when known.
    pub cwd: Option<String>,
    /// Command line the shell is currently running, when shell integration
    /// reports it. `None` at a prompt.
    pub command: Option<String>,
    /// Life-cycle state.
    pub status: PaneStatus,
    /// Current grid size.
    pub size: Size,
    /// Client attached to the pane, if any.
    pub holder: Option<ClientInfo>,
    /// Creation time, in milliseconds since the Unix epoch.
    pub created_ms: u64,
    /// The pane rang the bell or posted a notification while unattached.
    pub attention: bool,
    /// The program wrote to the terminal a moment ago, and not as an echo
    /// of what was typed.
    pub busy: bool,
}

/// Parameters of a search.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    /// Text or regular expression to find.
    pub pattern: String,
    /// Treat `pattern` as a regular expression instead of literal text.
    pub regex: bool,
    /// Match letter case exactly.
    pub case_sensitive: bool,
    /// Search towards older output; otherwise towards newer output.
    pub backwards: bool,
}

/// Description of a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// Build of the server.
    pub build: String,
    /// Host name.
    pub hostname: String,
    /// Process identifier of the server.
    pub pid: u32,
    /// Start time of this server process, in milliseconds since the Unix epoch.
    pub started_ms: u64,
    /// Directory holding the server's durable state.
    pub state_dir: String,
}

/// Settings a server keeps for all its panes.
///
/// They live on the server because they apply when no client is connected,
/// for example when panes are restored after a reboot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    /// Lines of scrollback kept per pane.
    pub scrollback_lines: u32,
    /// Commands to start again in a pane restored after its program was lost
    /// to a reboot. The first matching rule wins.
    pub rerun_rules: Vec<RerunRule>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            scrollback_lines: 20_000,
            rerun_rules: Vec::new(),
        }
    }
}

/// Restarts an interrupted command when a pane is restored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RerunRule {
    /// Regular expression matched against the interrupted command line.
    pub pattern: String,
    /// Command to run instead. `$0` stands for the whole interrupted command
    /// line and `$1`, `$2`, … for capture groups of `pattern`.
    pub command: String,
}
