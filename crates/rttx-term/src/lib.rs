//! Headless terminal engine for the rttx server.
//!
//! [`alacritty_terminal`] does the emulation. This crate wraps it so that the
//! rest of the server deals only in rttx types: bytes from a PTY go in,
//! [`rttx_proto::screen::Frame`]s and effects come out, and
//! [`rttx_proto::input::Input`] events are turned into the bytes the program
//! in the pane expects. Nothing outside this crate names an emulator type,
//! which keeps the engine replaceable.

mod checkpoint;
mod emulator;
pub mod keys;
mod mouse;
mod render;
mod scanner;
mod search;

pub use checkpoint::Checkpoint;
pub use emulator::{Effect, Emulator, Options, Output};
pub use search::InvalidPattern;
