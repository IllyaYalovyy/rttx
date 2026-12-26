//! Wire protocol shared by the rttx client and server.
//!
//! The server owns every terminal: it runs the emulator, keeps the scrollback
//! and decides what a pane looks like. A client never sees PTY bytes. It
//! receives [`screen::FrameUpdate`]s, which describe rows of styled cells, and
//! sends back [`input::Input`] events that the server encodes for the program
//! running in the pane.
//!
//! Messages are [`postcard`]-encoded and framed with a little-endian `u32`
//! length (see [`codec`]). Both ends must speak exactly [`PROTOCOL_VERSION`];
//! the client replaces an older server instead of negotiating, which works
//! because panes outlive a server restart.

pub mod codec;
pub mod ids;
pub mod input;
pub mod message;
pub mod screen;

pub use ids::{ClientId, PaneId};
pub use message::{ClientMessage, Event, Request, Response, ServerMessage};

/// Version of the wire format. Bump on every change to a serialized type.
pub const PROTOCOL_VERSION: u32 = 2;

/// First bytes of both hello messages; rejects peers that are not rttx.
pub const MAGIC: [u8; 4] = *b"RTTX";
