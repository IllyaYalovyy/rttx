//! Starting a pane's program, and teaching shells to report to rttx.
//!
//! A pane without a command of its own runs the user's shell. For the shells
//! rttx knows, it adds start-up code that makes the shell say where it is
//! (OSC 7) and what it runs (OSC 133). That is how a pane knows its
//! directory and its running command without watching the process.

use std::io;
use std::path::{Path, PathBuf};

use rttx_proto::ids::PaneId;
use rttx_proto::screen::Size;

use super::store::Launch;
use crate::wire::SpawnRequest;

const BASHRC: &str = include_str!("shell_files/bashrc");
const ZSHENV: &str = include_str!("shell_files/zsh/.zshenv");
const FISH: &str = include_str!("shell_files/rttx.fish");

/// Variables describing the terminal that started the server, or the shell
/// session in it. They say nothing true about a pane.
const NOT_INHERITED: [&str; 10] = [
    "TERM",
    "COLORTERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "COLUMNS",
    "LINES",
    "WINDOWID",
    // A terminal that keeps a history for each of its sessions names the
    // file here; one set by the user's own files is set again by them.
    "HISTFILE",
    "RTTX_PANE",
    "RTTX_LOG",
];

/// Where a zsh started by an rttx keeps the user's own `ZDOTDIR` until its
/// start-up file hands it back.
const USER_ZDOTDIR: &str = "RTTX_USER_ZDOTDIR";

/// Writes the shell start-up files into `dir`.
pub(crate) fn install(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir.join("zsh"))?;
    std::fs::write(dir.join("bashrc"), BASHRC)?;
    std::fs::write(dir.join("zsh/.zshenv"), ZSHENV)?;
    std::fs::write(dir.join("rttx.fish"), FISH)
}

/// What to ask the keeper for to start a pane's program.
///
/// `server_env` is the environment of the server; the pane gets it with the
/// terminal's own variables replaced and the pane's variables added.
pub(crate) fn request(
    pane: PaneId,
    launch: &Launch,
    cwd: Option<&str>,
    size: Size,
    shell_dir: &Path,
    server_env: impl Iterator<Item = (String, String)>,
) -> SpawnRequest {
    let mut env: Vec<(String, String)> = server_env
        .filter(|(name, _)| !NOT_INHERITED.contains(&name.as_str()))
        .collect();
    // A server started from the pane of another rttx, whose zsh never gave
    // `ZDOTDIR` back, has that pane's directory there and the user's here.
    if let Some(at) = env.iter().position(|(name, _)| name == USER_ZDOTDIR) {
        let (_, user) = env.remove(at);
        env.retain(|(name, _)| name != "ZDOTDIR");
        env.push(("ZDOTDIR".to_owned(), user));
    }
    let mut set = |name: &str, value: String| {
        env.retain(|(existing, _)| existing != name);
        env.push((name.to_owned(), value));
    };
    set("TERM", "xterm-256color".to_owned());
    set("COLORTERM", "truecolor".to_owned());
    set("TERM_PROGRAM", "rttx".to_owned());
    set("RTTX_PANE", pane.to_string());
    for (name, value) in &launch.env {
        set(name, value.clone());
    }

    let lookup = |env: &[(String, String)], name: &str| {
        env.iter()
            .find(|(existing, _)| existing == name)
            .map(|(_, value)| value.clone())
    };
    let (program, args) = if let Some([program, args @ ..]) = launch.command.as_deref() {
        (program.clone(), args.to_vec())
    } else {
        let shell = lookup(&env, "SHELL")
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| "/bin/sh".to_owned());
        let args = match Path::new(&shell).file_name().and_then(|name| name.to_str()) {
            Some("bash") => {
                vec![
                    "--rcfile".to_owned(),
                    path_text(&shell_dir.join("bashrc")),
                    "-i".to_owned(),
                ]
            }
            Some("zsh") => {
                if let Some(user) = lookup(&env, "ZDOTDIR") {
                    env.push((USER_ZDOTDIR.to_owned(), user));
                }
                env.retain(|(name, _)| name != "ZDOTDIR");
                env.push(("ZDOTDIR".to_owned(), path_text(&shell_dir.join("zsh"))));
                vec!["-l".to_owned()]
            }
            Some("fish") => vec![
                "-l".to_owned(),
                "-C".to_owned(),
                format!(
                    "source {}",
                    fish_quote(&path_text(&shell_dir.join("rttx.fish")))
                ),
            ],
            Some("sh" | "dash" | "ash" | "ksh" | "mksh") => vec!["-l".to_owned()],
            _ => Vec::new(),
        };
        (shell, args)
    };

    let cwd = cwd
        .or(launch.cwd.as_deref())
        .map(str::to_owned)
        .or_else(|| lookup(&env, "HOME"))
        .map(PathBuf::from);
    SpawnRequest {
        pane,
        program,
        args,
        env,
        cwd,
        cols: size.cols,
        rows: size.rows,
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Quotes a word for fish.
fn fish_quote(word: &str) -> String {
    format!("'{}'", word.replace('\\', "\\\\").replace('\'', "\\'"))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn env(vars: &[(&str, &str)]) -> impl Iterator<Item = (String, String)> {
        vars.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn value<'a>(request: &'a SpawnRequest, name: &str) -> Option<&'a str> {
        let mut values = request.env.iter().filter(|(existing, _)| existing == name);
        let value = values.next().map(|(_, value)| value.as_str());
        assert!(values.next().is_none(), "{name} is set twice");
        value
    }

    fn shell_request(shell: &str, extra: &[(&str, &str)]) -> SpawnRequest {
        let mut vars = vec![("SHELL", shell), ("HOME", "/home/u"), ("TERM", "dumb")];
        vars.extend_from_slice(extra);
        request(
            PaneId::new(),
            &Launch::default(),
            None,
            Size::new(80, 24),
            Path::new("/state/shell"),
            env(&vars),
        )
    }

    #[test]
    fn bash_is_started_with_the_integration_as_its_startup_file() {
        let request = shell_request("/usr/bin/bash", &[]);
        assert_eq!(request.program, "/usr/bin/bash");
        assert_eq!(request.args, ["--rcfile", "/state/shell/bashrc", "-i"]);
        assert_eq!(request.cwd, Some(PathBuf::from("/home/u")));
        assert_eq!((request.cols, request.rows), (80, 24));
    }

    #[test]
    fn zsh_finds_the_integration_through_zdotdir_and_gets_the_users_back() {
        let request = shell_request("/bin/zsh", &[("ZDOTDIR", "/home/u/.config/zsh")]);
        assert_eq!(request.args, ["-l"]);
        assert_eq!(value(&request, "ZDOTDIR"), Some("/state/shell/zsh"));
        assert_eq!(
            value(&request, "RTTX_USER_ZDOTDIR"),
            Some("/home/u/.config/zsh")
        );

        let plain = shell_request("/bin/zsh", &[]);
        assert_eq!(value(&plain, "RTTX_USER_ZDOTDIR"), None);
    }

    #[test]
    fn what_the_pane_of_another_rttx_left_in_the_environment_is_not_passed_on() {
        let inherited = [
            ("ZDOTDIR", "/other/pane/zsh"),
            ("RTTX_USER_ZDOTDIR", "/home/u/.config/zsh"),
            ("HISTFILE", "/other/pane/history"),
        ];
        let zsh = shell_request("/bin/zsh", &inherited);
        assert_eq!(value(&zsh, "ZDOTDIR"), Some("/state/shell/zsh"));
        assert_eq!(
            value(&zsh, "RTTX_USER_ZDOTDIR"),
            Some("/home/u/.config/zsh")
        );
        let handed_back = zsh
            .env
            .iter()
            .filter(|(name, _)| name == "RTTX_USER_ZDOTDIR");
        assert_eq!(handed_back.count(), 1);
        assert_eq!(value(&zsh, "HISTFILE"), None);

        // A zsh started by hand in a bash pane reads the user's files too.
        let bash = shell_request("/bin/bash", &inherited);
        assert_eq!(value(&bash, "ZDOTDIR"), Some("/home/u/.config/zsh"));
        assert_eq!(value(&bash, "RTTX_USER_ZDOTDIR"), None);
        assert_eq!(value(&bash, "HISTFILE"), None);
    }

    #[test]
    fn fish_sources_the_integration_from_a_quoted_path() {
        let request = request(
            PaneId::new(),
            &Launch::default(),
            None,
            Size::new(80, 24),
            Path::new("/it's here/shell"),
            env(&[("SHELL", "/usr/bin/fish")]),
        );
        assert_eq!(
            request.args,
            ["-l", "-C", r"source '/it\'s here/shell/rttx.fish'"]
        );
    }

    #[test]
    fn an_unknown_shell_is_started_plainly_and_a_missing_one_falls_back_to_sh() {
        assert_eq!(shell_request("/opt/bin/nu", &[]).args, Vec::<String>::new());
        let request = request(
            PaneId::new(),
            &Launch::default(),
            None,
            Size::new(80, 24),
            Path::new("/s"),
            env(&[]),
        );
        assert_eq!(
            (request.program.as_str(), request.args.as_slice()),
            ("/bin/sh", &["-l".to_owned()][..])
        );
        assert_eq!(request.cwd, None);
    }

    #[test]
    fn the_pane_describes_itself_not_the_terminal_that_started_the_server() {
        let pane = PaneId::new();
        let launch = Launch {
            env: vec![("LANG".to_owned(), "C".to_owned())],
            ..Launch::default()
        };
        let request = request(
            pane,
            &launch,
            None,
            Size::new(80, 24),
            Path::new("/s"),
            env(&[
                ("TERM", "dumb"),
                ("COLUMNS", "10"),
                ("LANG", "en_US.UTF-8"),
                ("KEEP", "1"),
            ]),
        );
        assert_eq!(value(&request, "TERM"), Some("xterm-256color"));
        assert_eq!(value(&request, "COLORTERM"), Some("truecolor"));
        assert_eq!(value(&request, "COLUMNS"), None);
        assert_eq!(value(&request, "LANG"), Some("C"));
        assert_eq!(value(&request, "KEEP"), Some("1"));
        assert_eq!(
            value(&request, "RTTX_PANE"),
            Some(pane.to_string().as_str())
        );
    }

    #[test]
    fn a_command_replaces_the_shell_and_a_directory_is_honoured() {
        let launch = Launch {
            command: Some(vec!["htop".to_owned(), "-d".to_owned(), "5".to_owned()]),
            cwd: Some("/launch".to_owned()),
            ..Launch::default()
        };
        let at_launch = request(
            PaneId::new(),
            &launch,
            None,
            Size::new(80, 24),
            Path::new("/s"),
            env(&[]),
        );
        assert_eq!(
            (at_launch.program.as_str(), at_launch.args.len()),
            ("htop", 2)
        );
        assert_eq!(at_launch.cwd, Some(PathBuf::from("/launch")));

        let later = request(
            PaneId::new(),
            &launch,
            Some("/where/it/was"),
            Size::new(80, 24),
            Path::new("/s"),
            env(&[]),
        );
        assert_eq!(later.cwd, Some(PathBuf::from("/where/it/was")));
    }
}
