//! Connections from an rttx client to the servers on its hosts.
//!
//! A host is reached by running a program that speaks the protocol on its
//! standard streams: `rttx-server attach`, directly on this computer or
//! through `ssh` elsewhere (see [`Target`]). Nothing listens on the network
//! and nothing needs to be set up on a host beforehand: the client brings
//! its own server executable, installs it where it is missing and replaces
//! an older server that is running, without disturbing the programs in its
//! panes.
//!
//! A [`Link`] keeps such a connection up. It reports what it is doing as
//! [`State`]s, passes on the server's events, carries requests and input,
//! and reconnects after the connection is lost. What is on a host survives
//! all of that, so a client only has to attach its panes again.

mod binary;
mod link;
mod plan;
mod target;

pub use binary::locate_server;
pub use link::{Identity, Link, LinkError, LinkEvent, State};
pub use target::Target;
