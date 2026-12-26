//! Client-side state of rttx, free of any GUI toolkit.
//!
//! A server on each host owns the terminals; the client owns everything
//! around them: tabs and their split layouts, the list of hosts, the library
//! of places and commands, preferences, colour schemes and key bindings. This
//! crate holds that state as plain data with the logic that operates on it,
//! so it can be tested without a window, a network or an async runtime.

pub mod clipboard;
pub mod colors;
pub mod hosts;
pub mod keymap;
pub mod layout;
pub mod library;
pub mod session;
pub mod settings;
pub mod store;
