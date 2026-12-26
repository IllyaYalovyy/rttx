//! Each pane keeps the command history of its shell to itself.

#![allow(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers shared by tests"
)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use rttx_proto::ids::PaneId;
use rttx_proto::message::{Event, PaneInfo, PaneSpec, PaneStatus, Request, Response};
use rustix::process::Signal;
use support::{Client, Sandbox, eventually, kill, spec};

fn read(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap_or_default()
}

/// Where a shell is installed. A machine may lack one; the machine that
/// checks every change may not.
#[expect(
    clippy::print_stderr,
    reason = "a test that checks nothing on this machine says so"
)]
fn installed(shell: &str) -> Option<String> {
    let found = ["/usr/bin", "/bin", "/usr/local/bin"]
        .iter()
        .map(|dir| format!("{dir}/{shell}"))
        .find(|path| Path::new(path).exists());
    if found.is_none() {
        assert!(
            std::env::var_os("CI").is_none(),
            "{shell} is needed where every change is checked"
        );
        eprintln!("{shell} is not installed: its history is not tested here");
    }
    found
}

/// A pane running the shell, made from another one or by itself, once its
/// prompt is there.
fn shell_pane(client: &mut Client, like: Option<PaneId>, prompt: &str) -> PaneInfo {
    let pane = client.create(PaneSpec { like, ..spec(None) });
    client.attach(pane.id, false).unwrap();
    client.wait_screen(pane.id, "the prompt", |text| text.contains(prompt));
    pane
}

/// Runs a command that prints `said` and waits for that.
fn run(client: &mut Client, pane: PaneId, command: &str, said: &str) {
    client.type_text(pane, &format!("{command}\r"));
    client.wait_screen(pane, command, |text| {
        text.lines().any(|line| line.trim_end() == said)
    });
}

/// Has the shell list its history in capitals, which nothing typed is in,
/// and returns the screen once `expected` is on it.
fn listed(client: &mut Client, pane: PaneId, list: &str, expected: &str) -> String {
    client.type_text(pane, &format!("{list}\r"));
    client.wait_screen(pane, "the history", |text| text.contains(expected))
}

#[test]
fn bash_keeps_a_history_for_each_pane() {
    let sandbox = Sandbox::new();
    let own = sandbox.home().join(".bash_history");
    std::fs::write(&own, "echo from-before\n").unwrap();
    let mut client = sandbox.connect("laptop");
    let list = "history | tr a-z A-Z";

    // A pane starts with the history the shell would have had, in a file
    // of its own, which gets each command as it is run.
    let first = shell_pane(&mut client, None, "$");
    let first_file = sandbox.pane_dir(first.id).join("history");
    run(&mut client, first.id, "echo o\"\"ne", "one");
    eventually("the command in the history of its pane", || {
        read(&first_file).contains("echo o\"\"ne")
    });
    assert!(read(&first_file).starts_with("echo from-before\n"));
    assert_eq!(
        read(&own),
        "echo from-before\n",
        "the user's file is left alone"
    );

    // A pane made from it starts with what it ran, and then goes its way.
    let second = shell_pane(&mut client, Some(first.id), "$");
    let second_file = sandbox.pane_dir(second.id).join("history");
    run(&mut client, second.id, "echo t\"\"wo", "two");
    let shown = listed(&mut client, second.id, list, "ECHO T\"\"WO");
    assert!(shown.contains("ECHO O\"\"NE"), "{shown}");
    eventually("the command in the history of the second pane", || {
        read(&second_file).contains("echo t\"\"wo")
    });
    assert!(!read(&first_file).contains("echo t\"\"wo"));

    // A pane by itself knows nothing of what the others ran.
    let third = shell_pane(&mut client, None, "$");
    let shown = listed(&mut client, third.id, list, "ECHO FROM-BEFORE");
    assert!(!shown.contains("ECHO O\"\"NE"), "{shown}");
}

#[test]
fn the_history_of_a_pane_outlives_its_shell() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = shell_pane(&mut client, None, "$");
    run(&mut client, pane.id, "echo o\"\"ne", "one");

    // The shell is killed, with no chance to save anything.
    let Some(PaneStatus::Running { pid }) = pane.status else {
        panic!("the pane is not running: {:?}", pane.status);
    };
    kill(pid, Signal::KILL);
    client.wait_for("the end of the shell", |event| match event {
        Event::PaneChanged(info) if !matches!(info.status, Some(PaneStatus::Running { .. })) => {
            Some(())
        }
        _ => None,
    });

    assert_eq!(
        client.request(Request::RespawnPane { pane: pane.id }),
        Ok(Response::Done)
    );
    client.wait_screen(pane.id, "the new shell", |text| {
        text.contains("started again")
    });
    listed(&mut client, pane.id, "history | tr a-z A-Z", "ECHO O\"\"NE");
}

#[test]
fn zsh_keeps_a_history_for_each_pane() {
    let Some(zsh) = installed("zsh") else {
        return;
    };
    let sandbox = Sandbox::with_shell(&zsh);
    let own = sandbox.home().join(".zsh_history");
    std::fs::write(&own, "echo from-before\n").unwrap();
    std::fs::write(
        sandbox.home().join(".zshrc"),
        "HISTFILE=~/.zsh_history\nHISTSIZE=100\nSAVEHIST=100\nPS1='$ '\n",
    )
    .unwrap();
    // Some systems set completion up for everyone, and ask about the
    // directories of a machine like the one that checks every change.
    std::fs::write(sandbox.home().join(".zshenv"), "skip_global_compinit=1\n").unwrap();
    let mut client = sandbox.connect("laptop");
    let list = "fc -ln 1 | tr a-z A-Z";

    let first = shell_pane(&mut client, None, "$");
    let first_file = sandbox.pane_dir(first.id).join("history");
    run(&mut client, first.id, "echo o\"\"ne", "one");
    eventually("the command in the history of its pane", || {
        read(&first_file).contains("echo o\"\"ne")
    });
    assert!(read(&first_file).starts_with("echo from-before\n"));
    assert_eq!(
        read(&own),
        "echo from-before\n",
        "the user's file is left alone"
    );

    let second = shell_pane(&mut client, Some(first.id), "$");
    let second_file = sandbox.pane_dir(second.id).join("history");
    run(&mut client, second.id, "echo t\"\"wo", "two");
    let shown = listed(&mut client, second.id, list, "ECHO T\"\"WO");
    assert!(shown.contains("ECHO O\"\"NE"), "{shown}");
    eventually("the command in the history of the second pane", || {
        read(&second_file).contains("echo t\"\"wo")
    });
    assert!(!read(&first_file).contains("echo t\"\"wo"));

    let third = shell_pane(&mut client, None, "$");
    let shown = listed(&mut client, third.id, list, "ECHO FROM-BEFORE");
    assert!(!shown.contains("ECHO O\"\"NE"), "{shown}");
}

#[test]
fn fish_keeps_a_history_for_each_pane() {
    let Some(fish) = installed("fish") else {
        return;
    };
    let sandbox = Sandbox::with_shell(&fish);
    let data = sandbox.home().join(".local/share/fish");
    std::fs::create_dir_all(&data).unwrap();
    let own = data.join("fish_history");
    let before = "- cmd: echo from-before\n  when: 1700000000\n";
    std::fs::write(&own, before).unwrap();
    let file = |pane: PaneId| -> PathBuf {
        let name = pane.to_string().replace('-', "_");
        data.join(format!("rttx_{name}_history"))
    };
    let mut client = sandbox.connect("laptop");
    let list = "history | string upper";

    let first = shell_pane(&mut client, None, ">");
    run(&mut client, first.id, "echo o\"\"ne", "one");
    eventually("the command in the history of its pane", || {
        read(&file(first.id)).contains("echo o\"\"ne")
    });
    assert!(read(&file(first.id)).contains("echo from-before"));
    assert_eq!(read(&own), before, "the user's file is left alone");

    // fish dates what it ran to the second, and a shell takes no notice
    // of what was run in the second it started in.
    std::thread::sleep(Duration::from_millis(1100));
    let second = shell_pane(&mut client, Some(first.id), ">");
    assert!(
        read(&file(second.id)).contains("echo o\"\"ne"),
        "the new pane has a copy of the history of the pane it was made from"
    );
    run(&mut client, second.id, "echo t\"\"wo", "two");
    let shown = listed(&mut client, second.id, list, "ECHO T\"\"WO");
    assert!(shown.contains("ECHO O\"\"NE"), "{shown}");
    eventually("the command in the history of the second pane", || {
        read(&file(second.id)).contains("echo t\"\"wo")
    });
    assert!(!read(&file(first.id)).contains("echo t\"\"wo"));

    let third = shell_pane(&mut client, None, ">");
    let shown = listed(&mut client, third.id, list, "ECHO FROM-BEFORE");
    assert!(!shown.contains("ECHO O\"\"NE"), "{shown}");

    // What fish keeps for a pane goes with the pane.
    assert_eq!(
        client.request(Request::ClosePane { pane: first.id }),
        Ok(Response::Done)
    );
    eventually("the history of the closed pane to be deleted", || {
        !file(first.id).exists()
    });
    assert!(file(second.id).exists());
}
