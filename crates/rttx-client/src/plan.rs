//! What to do about the server a connection reached.

use rttx_proto::{Hello, PROTOCOL_VERSION};
use semver::Version;

/// The client's decision once a server has introduced itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Talk to it.
    Proceed,
    /// Replace it with this client's version first.
    Replace,
    /// It cannot be used, and why.
    Refuse(String),
}

/// Decides what to do about a server, for a client of version `ours`.
///
/// An older server is replaced, which its panes survive. A newer one of
/// the same generation of the protocol is talked to as it is: the protocol
/// grows by addition, so it understands this client, and what it says
/// that this client does not know is skipped. Replacing it would send it
/// back and forth between clients of different versions. Only a server of
/// a later generation cannot be used, and then the client is the thing to
/// update.
pub(crate) fn plan(ours: &str, server: &Hello) -> Plan {
    if server.protocol > PROTOCOL_VERSION {
        return Plan::Refuse(format!(
            "The server there is newer (version {}) than this rttx (version {ours}). \
             Update rttx on this computer.",
            server.build
        ));
    }
    if server.protocol < PROTOCOL_VERSION || older(&server.build, ours) {
        return Plan::Replace;
    }
    Plan::Proceed
}

/// Whether version `theirs` precedes `ours`. Versions that cannot be read
/// are not compared.
fn older(theirs: &str, ours: &str) -> bool {
    match (Version::parse(theirs), Version::parse(ours)) {
        (Ok(theirs), Ok(ours)) => theirs < ours,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use uuid::Uuid;

    use super::*;

    fn server(protocol: u32, build: &str) -> Hello {
        Hello {
            protocol,
            build: build.to_owned(),
            name: "host".to_owned(),
            id: Uuid::nil(),
        }
    }

    #[test]
    fn a_server_of_the_same_version_is_used() {
        assert_eq!(
            plan("2.1.0", &server(PROTOCOL_VERSION, "2.1.0")),
            Plan::Proceed
        );
    }

    #[test]
    fn an_older_server_is_replaced() {
        assert_eq!(
            plan("2.1.0", &server(PROTOCOL_VERSION, "2.0.9")),
            Plan::Replace
        );
        assert_eq!(
            plan("2.1.0", &server(PROTOCOL_VERSION, "2.1.0-alpha.1")),
            Plan::Replace
        );
        assert_eq!(
            plan("2.1.0", &server(PROTOCOL_VERSION - 1, "2.1.0")),
            Plan::Replace
        );
    }

    #[test]
    fn a_newer_server_that_speaks_the_same_protocol_is_used_as_it_is() {
        assert_eq!(
            plan("2.1.0", &server(PROTOCOL_VERSION, "2.2.0")),
            Plan::Proceed
        );
        assert_eq!(
            plan("2.1.0", &server(PROTOCOL_VERSION, "not a version")),
            Plan::Proceed
        );
    }

    #[test]
    fn a_server_of_a_newer_protocol_is_refused_with_advice() {
        let Plan::Refuse(reason) = plan("2.1.0", &server(PROTOCOL_VERSION + 1, "3.0.0")) else {
            panic!("expected a refusal");
        };
        assert!(
            reason.contains("3.0.0") && reason.contains("Update rttx"),
            "{reason}"
        );
    }
}
