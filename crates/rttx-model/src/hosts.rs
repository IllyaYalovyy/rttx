//! The computers the client can open panes on.
//!
//! The list is the TOML document `hosts.toml`. It always starts with the
//! local host; every other entry is reached through the system `ssh` binary.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::store::{self, StoreError, Unknown};

/// Stable identifier of a host.
///
/// It is chosen when the host is added and never changes afterwards, so a
/// host can be renamed without breaking the tabs that refer to it. A key
/// consists of lower-case ASCII letters, digits and dashes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HostKey(String);

/// A string that is not a valid [`HostKey`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid host key {0:?}: use lower-case letters, digits and dashes")]
pub struct InvalidHostKey(pub String);

impl HostKey {
    /// The key of the computer the client runs on.
    pub fn local() -> Self {
        Self("local".to_owned())
    }

    /// Whether this is the key of the local host.
    pub fn is_local(&self) -> bool {
        self.0 == "local"
    }

    /// Derives a key from a display name, avoiding the keys in `existing`.
    ///
    /// Letters and digits are kept in lower case, every run of other
    /// characters becomes one dash, and a name without any usable character
    /// yields `host`. If the result is taken, `-2`, `-3`, … is appended.
    pub fn from_name(name: &str, existing: &[Self]) -> Self {
        let mut slug = String::new();
        for ch in name.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
            } else if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
        }
        let slug = slug.trim_end_matches('-');
        let base = if slug.is_empty() { "host" } else { slug };

        let taken = |candidate: &str| existing.iter().any(|key| key.0 == candidate);
        if !taken(base) {
            return Self(base.to_owned());
        }
        let mut number = 2_u32;
        loop {
            let candidate = format!("{base}-{number}");
            if !taken(&candidate) {
                return Self(candidate);
            }
            number += 1;
        }
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HostKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for HostKey {
    type Error = InvalidHostKey;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let valid = !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if valid {
            Ok(Self(value))
        } else {
            Err(InvalidHostKey(value))
        }
    }
}

impl FromStr for HostKey {
    type Err = InvalidHostKey;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_from(s.to_owned())
    }
}

impl From<HostKey> for String {
    fn from(key: HostKey) -> Self {
        key.0
    }
}

/// How a host is reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum HostKind {
    /// The computer the client runs on.
    Local,
    /// A computer reached with the system `ssh` binary.
    Ssh {
        /// Anything `ssh` accepts as a destination: a configured alias,
        /// `user@host` or a bare host name.
        destination: String,
        /// Port to connect to, when not the default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        /// Private key to authenticate with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity_file: Option<PathBuf>,
        /// Host to connect through, as for `ssh -J`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jump: Option<String>,
        /// What the file says about the connection that this build does
        /// not know.
        #[serde(flatten)]
        unknown: Unknown,
    },
    /// A way to reach a host that this build does not know, as the file
    /// describes it. The host is listed and cannot be connected to; what
    /// the file says is kept.
    #[serde(untagged)]
    Other(Unknown),
}

impl HostKind {
    /// A computer reached with `ssh` at `destination`, with nothing else
    /// said about the connection.
    pub fn ssh(destination: impl Into<String>) -> Self {
        Self::Ssh {
            destination: destination.into(),
            port: None,
            identity_file: None,
            jump: None,
            unknown: Unknown::default(),
        }
    }
}

/// One entry of the host list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    /// Identifier that tabs and preferences refer to.
    pub key: HostKey,
    /// Name shown to the user.
    pub name: String,
    /// How the host is reached.
    pub kind: HostKind,
    /// Labels that decide which places and commands are offered on the host.
    #[serde(default)]
    pub tags: Vec<String>,
    /// What the file says about the host that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

/// What the computer the client runs on is called until the user says
/// otherwise.
const LOCAL_NAME: &str = "local";
/// What the first builds called it, and wrote into their files.
const FORMER_LOCAL_NAME: &str = "This computer";

impl Host {
    /// The entry for the computer the client runs on.
    pub fn local() -> Self {
        Self {
            key: HostKey::local(),
            name: LOCAL_NAME.to_owned(),
            kind: HostKind::Local,
            tags: Vec::new(),
            unknown: Unknown::default(),
        }
    }

    /// The name to show for the host. A name that an earlier build gave
    /// this computer, and wrote into its file, is shown as this build
    /// gives it; the file keeps what it says.
    #[must_use]
    pub fn title(&self) -> &str {
        if self.key.is_local() && self.name == FORMER_LOCAL_NAME {
            LOCAL_NAME
        } else {
            &self.name
        }
    }
}

/// The host list; the local host is always its first entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hosts {
    /// The hosts in display order.
    #[serde(default)]
    pub hosts: Vec<Host>,
    /// What the file holds besides that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

impl Default for Hosts {
    fn default() -> Self {
        Self {
            hosts: vec![Host::local()],
            unknown: Unknown::default(),
        }
    }
}

impl Hosts {
    /// Loads `hosts.toml`; a missing file yields the default list.
    ///
    /// The result is passed through [`Hosts::normalize`].
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, StoreError> {
        let mut hosts: Self = store::load_toml(path)?;
        hosts.normalize();
        Ok(hosts)
    }

    /// Saves the list as `hosts.toml`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        store::save_toml(path, self)
    }

    /// Restores what the rest of the program relies on after loading a file
    /// someone may have edited: keys are unique (the first entry with a key
    /// wins) and the local host exists, is of kind [`HostKind::Local`] and
    /// comes first.
    pub fn normalize(&mut self) {
        let mut seen = HashSet::new();
        self.hosts.retain(|host| seen.insert(host.key.clone()));

        let mut local = match self.hosts.iter().position(|host| host.key.is_local()) {
            Some(index) => self.hosts.remove(index),
            None => Host::local(),
        };
        local.kind = HostKind::Local;
        self.hosts.insert(0, local);
    }

    /// The host with this key.
    pub fn get(&self, key: &HostKey) -> Option<&Host> {
        self.hosts.iter().find(|host| &host.key == key)
    }

    /// The host with this key, for editing.
    pub fn get_mut(&mut self, key: &HostKey) -> Option<&mut Host> {
        self.hosts.iter_mut().find(|host| &host.key == key)
    }

    /// Appends a host and returns the key derived from its name.
    pub fn add(&mut self, name: &str, kind: HostKind) -> HostKey {
        let existing: Vec<HostKey> = self.hosts.iter().map(|host| host.key.clone()).collect();
        let key = HostKey::from_name(name, &existing);
        self.hosts.push(Host {
            key: key.clone(),
            name: name.trim().to_owned(),
            kind,
            tags: Vec::new(),
            unknown: Unknown::default(),
        });
        key
    }

    /// Removes a host and returns it. The local host cannot be removed.
    pub fn remove(&mut self, key: &HostKey) -> Option<Host> {
        if key.is_local() {
            return None;
        }
        let index = self.hosts.iter().position(|host| &host.key == key)?;
        Some(self.hosts.remove(index))
    }
}

/// Why no `ssh` command line can be built for a host.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SshArgsError {
    /// The host is not reached over ssh.
    #[error("host {0} is not reached over ssh")]
    NotSsh(HostKey),
    /// The host is reached in a way this build does not know.
    #[error("this version of rttx does not know how host {0} is reached; a newer one set it up")]
    UnknownKind(HostKey),
    /// The destination is empty or would not be taken as one by `ssh`.
    #[error(
        "ssh destination {0:?} must not be empty, start with '-' or contain spaces or control characters"
    )]
    UnsafeDestination(String),
    /// The jump host is empty or would not be taken as one by `ssh`.
    #[error(
        "ssh jump host {0:?} must not be empty, start with '-' or contain spaces or control characters"
    )]
    UnsafeJump(String),
}

/// Arguments for the system `ssh` binary that connect to `host`.
///
/// The caller appends the remote command. The arguments are, in order:
/// `-p <port>`, `-i <identity file>` and `-J <jump host>` when configured;
/// options that forbid password prompts, share one connection per host
/// through a control socket in `runtime_dir` and detect a dead link within
/// 45 seconds; `-T`; and finally the destination.
///
/// # Errors
///
/// Fails for the local host, and for a destination or jump host that is
/// empty, starts with `-` or contains whitespace or control characters:
/// `ssh` would read such a value as an option or as several arguments.
pub fn ssh_args(host: &Host, runtime_dir: &Path) -> Result<Vec<String>, SshArgsError> {
    let (destination, port, identity_file, jump) = match &host.kind {
        HostKind::Ssh {
            destination,
            port,
            identity_file,
            jump,
            unknown: _,
        } => (destination, port, identity_file, jump),
        HostKind::Local => return Err(SshArgsError::NotSsh(host.key.clone())),
        HostKind::Other(_) => return Err(SshArgsError::UnknownKind(host.key.clone())),
    };
    if !is_safe_destination(destination) {
        return Err(SshArgsError::UnsafeDestination(destination.clone()));
    }

    let mut args = Vec::new();
    if let Some(port) = port {
        args.extend(["-p".to_owned(), port.to_string()]);
    }
    if let Some(identity_file) = identity_file {
        args.extend([
            "-i".to_owned(),
            identity_file.to_string_lossy().into_owned(),
        ]);
    }
    if let Some(jump) = jump {
        if !is_safe_destination(jump) {
            return Err(SshArgsError::UnsafeJump(jump.clone()));
        }
        args.extend(["-J".to_owned(), jump.clone()]);
    }
    for option in [
        "BatchMode=yes".to_owned(),
        "ControlMaster=auto".to_owned(),
        "ControlPersist=600".to_owned(),
        format!("ControlPath={}", control_path(runtime_dir)),
        "ServerAliveInterval=15".to_owned(),
        "ServerAliveCountMax=3".to_owned(),
    ] {
        args.extend(["-o".to_owned(), option]);
    }
    args.push("-T".to_owned());
    args.push(destination.clone());
    Ok(args)
}

/// Whether `ssh` takes the value as one destination and not as an option.
fn is_safe_destination(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

/// The `ControlPath` value for sockets in `runtime_dir`.
///
/// `ssh` parses the value like a line of its configuration file: `%` starts
/// a token and unquoted spaces separate arguments, so literal percent signs
/// are doubled and a directory containing whitespace is quoted. `%C` expands
/// to a hash of the connection parameters.
fn control_path(runtime_dir: &Path) -> String {
    let directory = runtime_dir.to_string_lossy().replace('%', "%%");
    let path = format!("{}/ssh-%C", directory.trim_end_matches('/'));
    if path.chars().any(char::is_whitespace) {
        format!("\"{path}\"")
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn key(text: &str) -> HostKey {
        text.parse().unwrap()
    }

    fn ssh(destination: &str) -> HostKind {
        HostKind::ssh(destination)
    }

    fn ssh_host(kind: HostKind) -> Host {
        Host {
            key: key("remote"),
            name: "Remote".to_owned(),
            kind,
            tags: Vec::new(),
            unknown: Unknown::default(),
        }
    }

    #[test]
    fn keys_are_slugs_of_the_name() {
        let cases = [
            ("Build Server", "build-server"),
            ("  db.prod-01  ", "db-prod-01"),
            ("user@example.com", "user-example-com"),
            ("Ünïcode", "n-code"),
            ("***", "host"),
            ("", "host"),
            ("A--B", "a-b"),
        ];
        for (name, expected) in cases {
            assert_eq!(HostKey::from_name(name, &[]).as_str(), expected, "{name:?}");
        }
    }

    #[test]
    fn a_taken_key_gets_the_next_free_number() {
        let existing = [key("web"), key("web-2"), key("local")];
        assert_eq!(HostKey::from_name("Web", &existing), key("web-3"));
        assert_eq!(HostKey::from_name("Local", &existing), key("local-2"));
        assert_eq!(HostKey::from_name("other", &existing), key("other"));
    }

    #[test]
    fn keys_reject_anything_but_lower_case_letters_digits_and_dashes() {
        for valid in ["local", "a", "web-2", "9"] {
            assert!(valid.parse::<HostKey>().is_ok(), "{valid:?}");
        }
        for invalid in ["", "Web", "a b", "a_b", "é", "a/b"] {
            assert_eq!(
                invalid.parse::<HostKey>(),
                Err(InvalidHostKey(invalid.to_owned())),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn the_local_key_is_recognised() {
        assert!(HostKey::local().is_local());
        assert_eq!(HostKey::local().to_string(), "local");
        assert!(!key("local-2").is_local());
    }

    #[test]
    fn the_default_list_holds_only_this_computer() {
        let hosts = Hosts::default();
        assert_eq!(hosts.hosts, vec![Host::local()]);
        assert_eq!(hosts.hosts[0].name, "local");
    }

    #[test]
    fn added_hosts_get_unique_keys_and_can_be_found() {
        let mut hosts = Hosts::default();
        let first = hosts.add("Build box", ssh("build"));
        let second = hosts.add("Build box", ssh("build2"));

        assert_eq!(first, key("build-box"));
        assert_eq!(second, key("build-box-2"));
        assert_eq!(hosts.get(&second).unwrap().kind, ssh("build2"));
        assert_eq!(hosts.get(&key("nope")), None);
    }

    #[test]
    fn a_host_can_be_edited_in_place() {
        let mut hosts = Hosts::default();
        let added = hosts.add("Box", ssh("box"));
        hosts.get_mut(&added).unwrap().tags.push("prod".to_owned());
        assert_eq!(hosts.get(&added).unwrap().tags, vec!["prod".to_owned()]);
    }

    #[test]
    fn removing_a_host_returns_it() {
        let mut hosts = Hosts::default();
        let added = hosts.add("Box", ssh("box"));
        assert_eq!(hosts.remove(&added).unwrap().name, "Box");
        assert_eq!(hosts.remove(&added), None);
        assert_eq!(hosts.hosts.len(), 1);
    }

    #[test]
    fn the_local_host_cannot_be_removed() {
        let mut hosts = Hosts::default();
        assert_eq!(hosts.remove(&HostKey::local()), None);
        assert_eq!(hosts, Hosts::default());
    }

    #[test]
    fn the_list_round_trips_through_toml() {
        let mut hosts = Hosts::default();
        let added = hosts.add(
            "Build box",
            HostKind::Ssh {
                destination: "ci@build.example.com".to_owned(),
                port: Some(2222),
                identity_file: Some(PathBuf::from("/home/u/.ssh/id_build")),
                jump: Some("bastion".to_owned()),
                unknown: Unknown::default(),
            },
        );
        hosts.get_mut(&added).unwrap().tags = vec!["ci".to_owned(), "linux".to_owned()];
        hosts.add("Plain", ssh("plain"));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.toml");
        hosts.save(&path).unwrap();
        assert_eq!(Hosts::load(&path).unwrap(), hosts);
    }

    #[test]
    fn a_hand_written_file_is_accepted() {
        let text = r#"
            [[hosts]]
            key = "web"
            name = "Web server"
            kind = { type = "ssh", destination = "web.example.com", port = 22 }
            tags = ["prod"]
        "#;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.toml");
        std::fs::write(&path, text).unwrap();

        let hosts = Hosts::load(&path).unwrap();
        assert_eq!(hosts.hosts.len(), 2);
        assert_eq!(hosts.hosts[0], Host::local());
        assert_eq!(
            hosts.hosts[1].kind,
            HostKind::Ssh {
                destination: "web.example.com".to_owned(),
                port: Some(22),
                identity_file: None,
                jump: None,
                unknown: Unknown::default(),
            }
        );
    }

    /// `hosts.toml` as the first build wrote it. This text is never
    /// changed: every later build has to read it as this one does.
    const KEPT: &str = r#"[[hosts]]
key = "local"
name = "This computer"
tags = []

[hosts.kind]
type = "local"

[[hosts]]
key = "build-box"
name = "Build box"
tags = [
    "ci",
    "linux",
]

[hosts.kind]
type = "ssh"
destination = "ci@build.example.com"
port = 2222
identity_file = "/home/u/.ssh/id_build"
jump = "bastion"
"#;

    fn kept() -> Hosts {
        let mut hosts = Hosts::default();
        // The name this computer had when the file was written.
        hosts.hosts[0].name = "This computer".to_owned();
        let added = hosts.add(
            "Build box",
            HostKind::Ssh {
                destination: "ci@build.example.com".to_owned(),
                port: Some(2222),
                identity_file: Some(PathBuf::from("/home/u/.ssh/id_build")),
                jump: Some("bastion".to_owned()),
                unknown: Unknown::default(),
            },
        );
        hosts.get_mut(&added).unwrap().tags = vec!["ci".to_owned(), "linux".to_owned()];
        hosts
    }

    #[test]
    fn a_name_that_a_build_gave_this_computer_is_shown_as_this_build_gives_it() {
        let mut hosts: Hosts = toml::from_str(KEPT).unwrap();
        assert_eq!(
            hosts.hosts[0].name, "This computer",
            "the file is as it was"
        );
        assert_eq!(hosts.hosts[0].title(), "local");
        assert_eq!(hosts.hosts[1].title(), "Build box");

        // One that the user chose is shown.
        hosts.hosts[0].name = "Laptop".to_owned();
        assert_eq!(hosts.hosts[0].title(), "Laptop");
    }

    #[test]
    fn a_list_of_an_older_build_is_read() {
        assert_eq!(toml::from_str::<Hosts>(KEPT).unwrap(), kept());
        assert_eq!(toml::to_string_pretty(&kept()).unwrap(), KEPT);
    }

    #[test]
    fn nothing_of_a_list_of_a_newer_build_is_lost_when_it_is_saved() {
        let newer = KEPT
            .replace(
                "[[hosts]]\nkey = \"local\"",
                "order = \"by-name\"\n\n[groups]\nwork = [\"build-box\"]\n\n[[hosts]]\nkey = \"local\"\ncolour = \"green\"",
            )
            .replace("jump = \"bastion\"", "jump = \"bastion\"\ncompression = true")
            + r#"
[hosts.kind.forward]
agent = true

[hosts.wake]
mac = "00:11:22:33:44:55"

[[hosts]]
key = "pod"
name = "A container"

[hosts.kind]
type = "kubectl"
context = "prod"
pod = "shell-0"
"#;
        let mut hosts: Hosts = store::testing::assert_toml_is_kept(&newer);

        // A host reached in a way this build does not know is listed, and
        // nothing is made of it.
        let pod = hosts.hosts.pop().unwrap();
        assert_eq!(pod.name, "A container");
        assert!(matches!(pod.kind, HostKind::Other(_)));
        assert_eq!(
            ssh_args(&pod, Path::new("/run")),
            Err(SshArgsError::UnknownKind(key("pod")))
        );
        // The hosts this build knows are reached as before.
        let args = |hosts: &Hosts| ssh_args(&hosts.hosts[1], Path::new("/run")).unwrap();
        assert_eq!(args(&hosts), args(&kept()));
        // Tidying the list, as loading does, keeps what is not known too.
        let before = toml::to_string_pretty(&hosts).unwrap();
        hosts.normalize();
        assert_eq!(toml::to_string_pretty(&hosts).unwrap(), before);
    }

    #[test]
    fn a_missing_file_loads_the_default_list() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Hosts::load(&dir.path().join("hosts.toml")).unwrap(),
            Hosts::default()
        );
    }

    #[test]
    fn an_invalid_key_in_the_file_is_a_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts.toml");
        std::fs::write(
            &path,
            "[[hosts]]\nkey = \"Bad Key\"\nname = \"x\"\nkind = { type = \"local\" }\n",
        )
        .unwrap();
        let error = Hosts::load(&path).unwrap_err();
        assert!(error.to_string().contains("invalid host key"), "{error}");
    }

    #[test]
    fn normalizing_puts_the_local_host_first_and_drops_duplicate_keys() {
        let mut renamed_local = Host::local();
        renamed_local.name = "Laptop".to_owned();
        renamed_local.kind = ssh("oops");
        let mut hosts = Hosts {
            hosts: vec![
                ssh_host(ssh("first")),
                renamed_local,
                ssh_host(ssh("second")),
            ],
            unknown: Unknown::default(),
        };
        hosts.normalize();

        assert_eq!(hosts.hosts.len(), 2);
        assert_eq!(hosts.hosts[0].key, HostKey::local());
        assert_eq!(hosts.hosts[0].name, "Laptop");
        assert_eq!(hosts.hosts[0].kind, HostKind::Local);
        assert_eq!(hosts.hosts[1].kind, ssh("first"));
    }

    #[test]
    fn ssh_arguments_end_with_the_destination() {
        let args = ssh_args(
            &ssh_host(ssh("user@example.com")),
            Path::new("/run/user/1000/rttx"),
        );
        assert_eq!(
            args.unwrap(),
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ControlMaster=auto",
                "-o",
                "ControlPersist=600",
                "-o",
                "ControlPath=/run/user/1000/rttx/ssh-%C",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-T",
                "user@example.com",
            ]
        );
    }

    #[test]
    fn port_identity_and_jump_come_before_the_options() {
        let host = ssh_host(HostKind::Ssh {
            destination: "box".to_owned(),
            port: Some(2200),
            identity_file: Some(PathBuf::from("/keys/id")),
            jump: Some("me@bastion:2222".to_owned()),
            unknown: Unknown::default(),
        });
        let args = ssh_args(&host, Path::new("/run")).unwrap();
        assert_eq!(
            args[..7],
            [
                "-p",
                "2200",
                "-i",
                "/keys/id",
                "-J",
                "me@bastion:2222",
                "-o"
            ]
        );
        assert_eq!(args.last().unwrap(), "box");
    }

    #[test]
    fn destinations_that_ssh_would_misread_are_rejected() {
        for bad in [
            "",
            "-oProxyCommand=evil",
            "host name",
            "host\tname",
            "host\nname",
            "a\u{7}b",
        ] {
            assert_eq!(
                ssh_args(&ssh_host(ssh(bad)), Path::new("/run")),
                Err(SshArgsError::UnsafeDestination(bad.to_owned())),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn jump_hosts_that_ssh_would_misread_are_rejected() {
        let host = ssh_host(HostKind::Ssh {
            destination: "box".to_owned(),
            port: None,
            identity_file: None,
            jump: Some("-oProxyCommand=evil".to_owned()),
            unknown: Unknown::default(),
        });
        assert_eq!(
            ssh_args(&host, Path::new("/run")),
            Err(SshArgsError::UnsafeJump("-oProxyCommand=evil".to_owned()))
        );
    }

    #[test]
    fn the_local_host_has_no_ssh_arguments() {
        assert_eq!(
            ssh_args(&Host::local(), Path::new("/run")),
            Err(SshArgsError::NotSsh(HostKey::local()))
        );
    }

    #[test]
    fn the_control_path_survives_spaces_and_percent_signs_in_the_directory() {
        let args = ssh_args(&ssh_host(ssh("box")), Path::new("/tmp/my dir/100%/")).unwrap();
        assert!(
            args.contains(&"ControlPath=\"/tmp/my dir/100%%/ssh-%C\"".to_owned()),
            "{args:?}"
        );
    }
}
