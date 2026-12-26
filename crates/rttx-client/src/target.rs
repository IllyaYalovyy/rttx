//! How the server on a host is reached.

use std::process::Stdio;

use tokio::process::Command;

use crate::binary::Binary;

/// Exit status of the attach script when the server is not installed.
pub(crate) const NOT_INSTALLED: i32 = 91;
/// Exit status of the attach script on a system the server cannot run on.
pub(crate) const UNSUPPORTED: i32 = 92;

/// A host, as the command line that runs things on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// A command that runs what is appended to it. Empty on this computer.
    runner: Vec<String>,
    place: Place,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// The server executable is this computer's own and is run from where
    /// it is.
    Here,
    /// The runner passes one argument to a shell on another system, where
    /// the server executable has to be installed first.
    Elsewhere,
}

impl Target {
    /// This computer.
    #[must_use]
    pub const fn local() -> Self {
        Self {
            runner: Vec::new(),
            place: Place::Here,
        }
    }

    /// A host reached with the system's `ssh`. The arguments are everything
    /// up to and including the destination.
    #[must_use]
    pub fn ssh(arguments: impl IntoIterator<Item = String>) -> Self {
        Self::elsewhere(std::iter::once("ssh".to_owned()).chain(arguments))
    }

    /// This computer, with `runner` put in front of the server's command
    /// line: a sandbox, or another user.
    #[must_use]
    pub fn here(runner: impl IntoIterator<Item = String>) -> Self {
        Self {
            runner: runner.into_iter().collect(),
            place: Place::Here,
        }
    }

    /// Another system, where `runner` followed by one more argument runs
    /// that argument in a shell, as `ssh` does.
    #[must_use]
    pub fn elsewhere(runner: impl IntoIterator<Item = String>) -> Self {
        Self {
            runner: runner.into_iter().collect(),
            place: Place::Elsewhere,
        }
    }

    /// Whether the server has to be installed before it can be run.
    pub(crate) fn installs(&self) -> bool {
        self.place == Place::Elsewhere
    }

    /// The command that speaks the protocol with the host's server.
    pub(crate) fn attach(&self, binary: &Binary) -> Command {
        match self.place {
            Place::Here => {
                let mut words = self.runner.iter().map(String::as_str);
                let mut command = match words.next() {
                    Some(program) => {
                        let mut command = Command::new(program);
                        command.args(words).arg(&binary.path);
                        command
                    }
                    None => Command::new(&binary.path),
                };
                command.arg("attach");
                command
            }
            Place::Elsewhere => self.shell(&attach_script(&binary.digest)),
        }
    }

    /// The command that installs the executable written to its input.
    pub(crate) fn install(&self, binary: &Binary) -> Command {
        self.shell(&install_script(&binary.digest, binary.size))
    }

    /// The runner with a script for the shell at the other end.
    fn shell(&self, script: &str) -> Command {
        let mut words = self.runner.iter();
        let mut command = Command::new(words.next().map_or("sh", String::as_str));
        command.args(words).arg(in_any_shell(script));
        command
    }
}

/// Settings every command of a link shares.
pub(crate) fn prepare(command: &mut Command) -> &mut Command {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
}

/// Wraps a script so that whatever shell the user has on the host hands it
/// to `sh` untouched. The script must not contain single quotes.
fn in_any_shell(script: &str) -> String {
    debug_assert!(
        !script.contains('\''),
        "scripts are passed in single quotes"
    );
    format!("exec sh -c '{script}'")
}

/// Where the executable with this digest lives on a host.
const DIRECTORY: &str = r#"b="${XDG_DATA_HOME:-$HOME/.local/share}/rttx/server"; d="$b/DIGEST""#;

/// Runs the installed server, or says with its exit status why it cannot.
fn attach_script(digest: &str) -> String {
    format!(
        r#"{DIRECTORY}; s="$(uname -sm)"; [ "$s" = "Linux x86_64" ] || {{ echo "rttx runs on Linux x86_64 hosts; this one is $s" >&2; exit {UNSUPPORTED}; }}; [ -x "$d/rttx-server" ] || exit {NOT_INSTALLED}; exec "$d/rttx-server" attach"#
    )
    .replace("DIGEST", digest)
}

/// Stores its input as the server executable, and removes other versions.
///
/// The file is put in place only when it has arrived whole, so a connection
/// lost half way leaves nothing that could be run. A server still running
/// from a removed version is not affected.
fn install_script(digest: &str, size: usize) -> String {
    format!(
        r#"umask 077; {DIRECTORY}; t="$d/rttx-server.$$"; mkdir -p "$d" && cat > "$t" && [ "$(wc -c < "$t")" -eq {size} ] && chmod 700 "$t" && mv "$t" "$d/rttx-server" || {{ rm -f "$t"; echo "the server could not be stored in $d" >&2; exit 1; }}; for o in "$b"/*; do [ "$o" = "$d" ] || rm -rf "$o"; done"#
    )
    .replace("DIGEST", digest)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use pretty_assertions::assert_eq;
    use tokio::io::AsyncWriteExt;

    use super::*;

    fn binary(digest: &str, size: usize) -> Binary {
        Binary {
            path: "/opt/rttx/rttx-server".into(),
            digest: digest.to_owned(),
            size,
        }
    }

    fn words(command: &Command) -> Vec<String> {
        let command = command.as_std();
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|word| word.to_string_lossy().into_owned())
            .collect()
    }

    /// A stand-in for `ssh host`: runs its last argument in a shell that
    /// sees `home` as the home directory, and programs in `bin` first.
    fn pretend_host(home: &Path, bin: Option<&Path>) -> Target {
        let path = std::env::var("PATH").unwrap();
        let path = bin.map_or_else(|| path.clone(), |bin| format!("{}:{path}", bin.display()));
        Target::elsewhere(
            [
                "env",
                "-u",
                "XDG_DATA_HOME",
                &format!("HOME={}", home.display()),
                &format!("PATH={path}"),
                "sh",
                "-c",
                r#"exec sh -c "$1""#,
                "ssh",
            ]
            .map(str::to_owned),
        )
    }

    async fn run(mut command: Command, input: &[u8]) -> (Option<i32>, String) {
        let mut child = prepare(&mut command).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input).await.unwrap();
        drop(stdin);
        let output = child.wait_with_output().await.unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    #[test]
    fn on_this_computer_the_executable_is_run_where_it_is() {
        assert_eq!(
            words(&Target::local().attach(&binary("abc", 1))),
            ["/opt/rttx/rttx-server", "attach"]
        );
        let sandboxed = Target::here(["env".to_owned(), "RTTX_HOME=/tmp/x".to_owned()]);
        assert_eq!(
            words(&sandboxed.attach(&binary("abc", 1))),
            ["env", "RTTX_HOME=/tmp/x", "/opt/rttx/rttx-server", "attach"]
        );
    }

    #[test]
    fn over_ssh_one_quoted_script_follows_the_destination() {
        let target = Target::ssh(["-p".to_owned(), "2222".to_owned(), "me@host".to_owned()]);
        let words = words(&target.attach(&binary("abc123", 1)));
        assert_eq!(words[..4], ["ssh", "-p", "2222", "me@host"]);
        assert_eq!(words.len(), 5);
        let script = &words[4];
        assert!(
            script.starts_with("exec sh -c '") && script.ends_with('\''),
            "{script}"
        );
        assert_eq!(
            script.matches('\'').count(),
            2,
            "nothing inside ends the quoting: {script}"
        );
        assert!(
            script.contains("/rttx/server\"; d=\"$b/abc123\""),
            "{script}"
        );
    }

    #[tokio::test]
    async fn a_host_without_the_server_says_so_and_gets_it_installed() {
        let home = tempfile::tempdir().unwrap();
        let host = pretend_host(home.path(), None);
        let contents = b"#!/bin/sh\necho \"it runs: $1\" >&2\n";
        let binary = binary("0123abcd", contents.len());

        let (status, _) = run(host.attach(&binary), b"").await;
        assert_eq!(status, Some(NOT_INSTALLED));

        let (status, errors) = run(host.install(&binary), contents).await;
        assert_eq!((status, errors.as_str()), (Some(0), ""));
        let installed = home
            .path()
            .join(".local/share/rttx/server/0123abcd/rttx-server");
        assert_eq!(std::fs::read(&installed).unwrap(), contents);
        let mode = std::fs::metadata(&installed).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);

        let (status, errors) = run(host.attach(&binary), b"").await;
        assert_eq!((status, errors.as_str()), (Some(0), "it runs: attach\n"));
    }

    #[tokio::test]
    async fn installing_a_version_removes_the_others() {
        let home = tempfile::tempdir().unwrap();
        let host = pretend_host(home.path(), None);
        let versions = home.path().join(".local/share/rttx/server");

        run(host.install(&binary("old", 3)), b"old").await;
        assert!(versions.join("old/rttx-server").exists());
        run(host.install(&binary("new", 3)), b"new").await;
        assert!(versions.join("new/rttx-server").exists());
        assert!(!versions.join("old").exists());
    }

    #[tokio::test]
    async fn an_upload_cut_short_leaves_nothing_behind() {
        let home = tempfile::tempdir().unwrap();
        let host = pretend_host(home.path(), None);

        let (status, errors) = run(host.install(&binary("cafe", 100)), b"only a part").await;
        assert_eq!(status, Some(1));
        assert!(errors.contains("could not be stored"), "{errors}");
        let directory = home.path().join(".local/share/rttx/server/cafe");
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_host_of_another_kind_is_told_apart_from_one_without_the_server() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let uname = bin.path().join("uname");
        std::fs::write(&uname, "#!/bin/sh\necho Darwin arm64\n").unwrap();
        std::fs::set_permissions(&uname, std::fs::Permissions::from_mode(0o755)).unwrap();
        let host = pretend_host(home.path(), Some(bin.path()));

        let (status, errors) = run(host.attach(&binary("abc", 1)), b"").await;
        assert_eq!(status, Some(UNSUPPORTED));
        assert_eq!(
            errors,
            "rttx runs on Linux x86_64 hosts; this one is Darwin arm64\n"
        );
    }
}
