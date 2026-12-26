//! Wire protocol shared by the rttx client and server.
//!
//! The server owns every terminal: it runs the emulator, keeps the scrollback
//! and decides what a pane looks like. A client never sees PTY bytes. It
//! receives [`screen::FrameUpdate`]s, which describe rows of styled cells, and
//! sends back [`input::Input`] events that the server encodes for the program
//! running in the pane.
//!
//! A connection is a stream of frames (see [`codec`]). It starts with a
//! [`hello`] in each direction, the one part that is fixed for good. The
//! messages after it are written by rules that let them grow without a
//! peer having to keep up (see [`cbor`]): a client and a server of
//! different builds work together, each ignoring what it does not know.
//!
//! A client still replaces a server that is older than itself, which is
//! cheap because panes outlive it. It does so to bring what is new to the
//! host, not because it could not talk to the old one.

pub mod cbor;
pub mod codec;
pub mod hello;
pub mod ids;
pub mod input;
pub mod message;
pub mod screen;

pub use hello::{Hello, MAGIC};
pub use ids::{ClientId, PaneId};
pub use message::{ClientMessage, Event, Request, Response, ServerMessage};

/// Generation of the protocol.
///
/// It changes only when the messages after the hello can no longer be read
/// by the rules of [`cbor`], which those rules are there to prevent. Two
/// peers of different generations have nothing to say to each other but
/// [`codec::Outgoing::Replace`].
///
/// 1 and 2 were the first builds of rttx 2, whose messages could not grow.
pub const PROTOCOL_VERSION: u32 = 3;
