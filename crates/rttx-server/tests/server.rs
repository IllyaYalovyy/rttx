//! The server as a client sees it, with real shells on real terminals.

#![allow(clippy::panic, clippy::unwrap_used, reason = "helpers shared by tests")]

mod support;

use std::time::Duration;

use pretty_assertions::assert_eq;
use rttx_proto::PROTOCOL_VERSION;
use rttx_proto::input::{Input, Mods};
use rttx_proto::message::{
    ClientMessage, DetachReason, Error, Event, PaneInfo, PaneStatus, Request, RerunRule, Response,
    SearchQuery, ServerConfig, ServerMessage, StopReason,
};
use rttx_proto::screen::Size;
use rttx_proto::{Hello, cbor};
use rustix::process::Signal;
use support::{Sandbox, alive, eventually, kill, parent, spec};

fn pid_of(pane: &PaneInfo) -> u32 {
    match &pane.status {
        Some(PaneStatus::Running { pid }) => *pid,
        other => panic!("the pane is not running: {other:?}"),
    }
}

fn worker_pid(client: &mut support::Client) -> u32 {
    match client.request(Request::ServerInfo) {
        Ok(Response::Server(info)) => info.pid,
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn a_pane_runs_a_shell_and_shows_what_it_prints() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();

    client.type_text(pane.id, "echo hello-$((6 * 7))\r");
    client.wait_screen(pane.id, "the command's output", |text| {
        text.contains("hello-42")
    });

    let listed = client.panes();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, pane.id);
    assert_eq!(
        listed[0].holder.as_ref().map(|holder| holder.name.as_str()),
        Some("laptop")
    );
}

#[test]
fn the_shell_reports_its_directory_and_the_command_it_runs() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();

    // The shell says what it is about to run before it runs it. The word
    // the command prints, which reads differently as typed, shows that it
    // got to the new directory: interrupted before that, the shell would
    // still be where it was.
    client.type_text(pane.id, "cd /tmp && echo the\"\"re && sleep 300\r");
    client.wait_for("the running command", |event| match event {
        Event::PaneChanged(info) => info
            .command
            .as_deref()
            .filter(|c| c.contains("sleep 300"))
            .map(drop),
        _ => None,
    });
    client.wait_screen(pane.id, "the command to get going", |text| {
        text.contains("there")
    });
    client.press(pane.id, 'c', Mods::CTRL);
    client.wait_for(
        "the command to finish in the new directory",
        |event| match event {
            Event::PaneChanged(info) => {
                (info.command.is_none() && info.cwd.as_deref() == Some("/tmp")).then_some(())
            }
            _ => None,
        },
    );
}

#[test]
fn one_client_holds_a_pane_until_another_takes_it_over() {
    let sandbox = Sandbox::new();
    let mut home = sandbox.connect("home");
    let mut work = sandbox.connect("work");
    let pane = home.shell();

    // Both see the pane; only one has it.
    assert_eq!(work.panes().len(), 1);
    match work.attach(pane.id, false) {
        Err(Error::Held(holder)) => assert_eq!(holder.name, "home"),
        other => panic!("expected a refusal, got {other:?}"),
    }

    let info = work.attach(pane.id, true).unwrap();
    assert_eq!(
        info.holder.map(|holder| holder.name),
        Some("work".to_owned())
    );
    let reason = home.wait_for("the takeover notice", |event| match event {
        Event::Detached { reason, .. } => Some(reason.clone()),
        _ => None,
    });
    assert!(matches!(reason, Some(DetachReason::TakenOver(by)) if by.name == "work"));

    // The previous holder can no longer type; the new one can.
    home.type_text(pane.id, "echo from-home\r");
    work.type_text(pane.id, "echo from-work\r");
    let text = work.wait_screen(pane.id, "the new holder's input", |text| {
        text.contains("from-work\n")
    });
    assert!(!text.contains("from-home"));
}

#[test]
fn a_disconnected_client_frees_its_panes() {
    let sandbox = Sandbox::new();
    let mut observer = sandbox.connect("observer");
    let mut laptop = sandbox.connect("laptop");
    let pane = laptop.shell();
    drop(laptop);

    observer.wait_for("the pane to be free", |event| match event {
        Event::PaneChanged(info) if info.id == pane.id && info.holder.is_none() => Some(()),
        _ => None,
    });
    assert!(observer.attach(pane.id, false).is_ok());
}

#[test]
fn a_pane_keeps_its_size_while_no_client_shows_it() {
    let sandbox = Sandbox::new();
    let mut observer = sandbox.connect("observer");
    let mut laptop = sandbox.connect("laptop");
    let pane = laptop.shell();
    let large = Size::new(132, 43);
    laptop.send(&ClientMessage::Input {
        pane: pane.id,
        input: Input::Resize(large),
    });
    laptop.type_text(pane.id, "stty size\n");
    laptop.wait_screen(pane.id, "the new size", |text| text.contains("43 132"));

    // The window closes or the connection drops: nothing is resized.
    drop(laptop);
    let free = observer.wait_for("the pane to be free", |event| match event {
        Event::PaneChanged(info) if info.id == pane.id && info.holder.is_none() => {
            Some(info.clone())
        }
        _ => None,
    });
    assert_eq!(free.size, large);

    // A client that has not laid its window out yet takes the pane as it
    // is, and so does the program in it.
    let attached = observer.attach_sized(pane.id, None, false).unwrap();
    assert_eq!(attached.size, large);
    observer.wait_screen(pane.id, "the screen", |text| text.contains("43 132"));
    assert_eq!(observer.screen(pane.id).unwrap().size, large);
    observer.type_text(pane.id, "clear; stty size\n");
    observer.wait_screen(pane.id, "the size the program sees", |text| {
        text.starts_with("43 132")
    });
}

#[test]
fn a_pane_says_when_its_program_is_writing() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("client");
    let pane = client.shell();
    let busy = |client: &mut support::Client, wanted: bool, what: &str| {
        client.wait_for(what, |event| match event {
            Event::PaneChanged(info) if info.id == pane.id && info.busy == wanted => Some(()),
            _ => None,
        });
    };
    let quiet = |client: &mut support::Client| {
        for _ in 0..100 {
            if client.panes().iter().all(|info| !info.busy) {
                return;
            }
            client.idle(Duration::from_millis(100));
        }
        panic!("the pane never got quiet");
    };
    // The prompt is written, then nothing.
    quiet(&mut client);

    // What is typed comes back as an echo: that is not the program at
    // work. On a computer with much else to do an echo can come late, so
    // one that is taken for what it is proves the point.
    let echoed_quietly = (0..5).any(|_| {
        quiet(&mut client);
        client.type_text(pane.id, "#");
        client.idle(Duration::from_millis(500));
        client.panes().iter().all(|info| !info.busy)
    });
    assert!(echoed_quietly);

    quiet(&mut client);
    client.type_text(pane.id, "\nsleep 0.5; echo done; sleep 0.5; echo again\n");
    busy(&mut client, true, "the program to write");
    client.wait_screen(pane.id, "the output", |text| text.contains("again"));
    busy(&mut client, false, "the program to be quiet again");
}

#[test]
fn panes_survive_a_crash_of_the_worker() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();
    let shell = pid_of(&pane);
    client.type_text(pane.id, "MARK=still-$$; echo before-the-crash\r");
    client.wait_screen(pane.id, "output", |text| {
        text.contains("before-the-crash\n")
    });

    let worker = worker_pid(&mut client);
    kill(worker, Signal::KILL);
    client.wait_closed();

    let mut client = sandbox.connect_as("laptop", client.id);
    assert_ne!(worker_pid(&mut client), worker);
    let listed = client.panes();
    assert_eq!(listed.len(), 1);
    assert_eq!(pid_of(&listed[0]), shell, "the same shell is still running");

    client.attach(pane.id, false).unwrap();
    client.wait_screen(pane.id, "the screen from before", |text| {
        text.contains("before-the-crash\n")
    });
    client.type_text(pane.id, "echo $MARK\r");
    client.wait_screen(pane.id, "the shell's memory", |text| {
        text.contains(&format!("still-{shell}\n"))
    });
}

#[test]
fn an_upgrade_replaces_the_server_under_running_programs() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();
    let shell = pid_of(&pane);
    let worker = worker_pid(&mut client);
    let keeper = parent(worker);
    client.type_text(pane.id, "echo before-the-upgrade\r");
    client.wait_screen(pane.id, "output", |text| {
        text.contains("before-the-upgrade\n")
    });

    client.replace();
    client.wait_for("the notice", |event| {
        matches!(event, Event::Stopping(Some(StopReason::Upgrade))).then_some(())
    });
    client.wait_closed();

    let mut client = sandbox.connect_as("laptop", client.id);
    let new_worker = worker_pid(&mut client);
    assert_ne!(new_worker, worker);
    assert_eq!(
        parent(new_worker),
        keeper,
        "the keeper is the same process, running anew"
    );
    assert_eq!(pid_of(&client.panes()[0]), shell);
    client.attach(pane.id, false).unwrap();
    client.type_text(pane.id, "echo after-the-upgrade\r");
    let text = client.wait_screen(pane.id, "a working shell", |text| {
        text.contains("after-the-upgrade\n")
    });
    assert!(text.contains("before-the-upgrade\n"));
}

#[test]
fn a_newer_client_can_replace_a_server_it_cannot_talk_to() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();
    let shell = pid_of(&pane);
    let worker = worker_pid(&mut client);

    let mut newer = sandbox.raw();
    let id = newer.id;
    let server = newer.introduce(&Hello {
        protocol: PROTOCOL_VERSION + 1,
        build: "from the future".to_owned(),
        name: "time traveller".to_owned(),
        id,
    });
    assert_eq!(server.protocol, PROTOCOL_VERSION);
    newer.replace();
    assert_eq!(newer.next_message(), None, "the connection is closed");
    client.wait_closed();

    let mut client = sandbox.connect_as("laptop", client.id);
    assert_ne!(worker_pid(&mut client), worker);
    assert_eq!(pid_of(&client.panes()[0]), shell);
}

/// Ends every process of the server at once, as a power cut would.
fn power_cut(client: &mut support::Client, shells: &[u32]) {
    let worker = worker_pid(client);
    let keeper = parent(worker);
    kill(keeper, Signal::KILL);
    kill(worker, Signal::KILL);
    client.wait_closed();
    for shell in shells {
        eventually("the shell to end with its terminal", || !alive(*shell));
    }
}

#[test]
fn after_a_reboot_panes_come_back_and_rules_decide_what_runs_again() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let rules = vec![RerunRule {
        pattern: r"^sleep (\d+)$".to_owned(),
        command: "echo would-sleep-$1".to_owned(),
    }];
    let config = ServerConfig {
        rerun_rules: Some(rules),
        ..ServerConfig::default()
    };
    assert_eq!(
        client.request(Request::SetConfig(config.clone())),
        Ok(Response::Done)
    );

    let resumed = client.shell();
    let idle = client.shell();
    client.type_text(resumed.id, "cd /tmp; echo before-the-reboot\r");
    client.wait_screen(resumed.id, "output", |text| {
        text.contains("before-the-reboot\n")
    });
    client.type_text(resumed.id, "sleep 300\r");
    client.type_text(idle.id, "echo idle-pane\r");
    client.wait_screen(idle.id, "output", |text| text.contains("idle-pane\n"));
    client.wait_for("the running command", |event| match event {
        Event::PaneChanged(info) => (info.command.as_deref() == Some("sleep 300")).then_some(()),
        _ => None,
    });
    client.idle(Duration::from_millis(300));

    power_cut(&mut client, &[pid_of(&resumed), pid_of(&idle)]);

    let mut client = sandbox.connect_as("laptop", client.id);
    assert_eq!(
        client.request(Request::GetConfig),
        Ok(Response::Config(ServerConfig {
            scrollback_lines: Some(20_000),
            ..config
        }))
    );
    let listed = client.panes();
    assert_eq!(listed.len(), 2);
    for pane in &listed {
        assert_ne!(pid_of(pane), 0);
    }

    client.attach(resumed.id, false).unwrap();
    let text = client.wait_screen(resumed.id, "the command run again", |text| {
        text.contains("would-sleep-300\n")
    });
    assert!(
        text.contains("before-the-reboot\n"),
        "the old output is still there:\n{text}"
    );
    assert!(text.contains("restored after a restart"));
    client.type_text(resumed.id, "pwd\r");
    client.wait_screen(resumed.id, "the old directory", |text| {
        text.contains("\n/tmp\n")
    });

    client.attach(idle.id, false).unwrap();
    let text = client.wait_screen(idle.id, "the idle pane", |text| {
        text.contains("restored after a restart")
    });
    assert!(text.contains("idle-pane\n"));
    assert!(!text.contains("would-sleep"));
}

#[test]
fn programs_ended_by_a_shutdown_are_restored_not_reported_as_failed() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();
    let shell = pid_of(&pane);
    client.type_text(pane.id, "echo before-the-shutdown\r");
    client.wait_screen(pane.id, "output", |text| {
        text.contains("before-the-shutdown\n")
    });

    // A system going down signals everything at about the same time.
    let worker = worker_pid(&mut client);
    let keeper = parent(worker);
    kill(shell, Signal::HUP);
    kill(worker, Signal::TERM);
    client.wait_closed();
    kill(keeper, Signal::KILL);
    eventually("the shell to end", || !alive(shell));

    let mut client = sandbox.connect_as("laptop", client.id);
    let listed = client.panes();
    assert_eq!(listed.len(), 1);
    assert_ne!(pid_of(&listed[0]), shell, "a new shell was started");
    client.attach(pane.id, false).unwrap();
    client.wait_screen(pane.id, "the old output", |text| {
        text.contains("before-the-shutdown\n") && text.contains("restored after a restart")
    });
}

#[test]
fn a_failed_program_stays_to_be_read_and_can_be_started_again() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.create(spec(Some(&["/bin/sh", "-c", "echo it-broke; exit 3"])));

    let status = client.wait_for("the exit", |event| match event {
        Event::PaneChanged(info) if !matches!(info.status, Some(PaneStatus::Running { .. })) => {
            Some((info.status.clone(), info.attention))
        }
        _ => None,
    });
    assert_eq!(
        status,
        (
            Some(PaneStatus::Exited {
                code: Some(3),
                signal: None
            }),
            true
        )
    );

    client.attach(pane.id, false).unwrap();
    client.wait_screen(pane.id, "what it printed", |text| {
        text.contains("it-broke\n") && text.contains("exited with code 3")
    });

    assert_eq!(
        client.request(Request::RespawnPane { pane: pane.id }),
        Ok(Response::Done)
    );
    client.wait_screen(pane.id, "a second run", |text| {
        text.matches("it-broke\n").count() == 2 && text.contains("started again")
    });

    assert_eq!(
        client.request(Request::ClosePane { pane: pane.id }),
        Ok(Response::Done)
    );
    client.wait_for("the removal", |event| {
        matches!(event, Event::PaneRemoved(id) if *id == pane.id).then_some(())
    });
    assert!(!sandbox.pane_dir(pane.id).exists());
}

#[test]
fn a_shell_that_exits_cleanly_takes_its_pane_with_it() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();
    client.type_text(pane.id, "exit\r");

    let reason = client.wait_for("the detach notice", |event| match event {
        Event::Detached { reason, .. } => Some(reason.clone()),
        _ => None,
    });
    assert_eq!(reason, Some(DetachReason::Closed));
    client.wait_for("the removal", |event| {
        matches!(event, Event::PaneRemoved(id) if *id == pane.id).then_some(())
    });
    assert_eq!(client.panes(), vec![]);
}

#[test]
fn closing_a_pane_ends_its_program() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();
    let shell = pid_of(&pane);
    client.type_text(pane.id, "sleep 300\r");

    assert_eq!(
        client.request(Request::ClosePane { pane: pane.id }),
        Ok(Response::Done)
    );
    client.wait_for("the removal", |event| {
        matches!(event, Event::PaneRemoved(id) if *id == pane.id).then_some(())
    });
    eventually("the shell to end", || !alive(shell));
}

#[test]
fn a_program_that_cannot_be_started_leaves_no_pane() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let result = client.request(Request::CreatePane(spec(Some(&["/no/such/program"]))));
    assert!(matches!(result, Err(Error::Spawn(_))), "{result:?}");
    assert_eq!(client.panes(), vec![]);
}

#[test]
fn a_slow_client_gets_fewer_frames_and_never_a_stale_one() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();
    client.wait_screen(pane.id, "a prompt", |text| text.contains('$'));
    client.idle(Duration::from_millis(200));

    client.acknowledge = false;
    let before = client.frames[&pane.id];
    client.type_text(
        pane.id,
        "for n in 1 2 3 4 5 6; do echo line-$n; sleep 0.1; done; echo the-$((40 + 2))-end\r",
    );
    client.idle(Duration::from_millis(1500));
    assert_eq!(
        client.frames[&pane.id] - before,
        1,
        "one frame is sent and then the server waits"
    );
    assert!(!client.text(pane.id).contains("the-42-end"));

    // Confirming it brings the latest screen, not the ones in between.
    let seq = before + 1;
    client.send(&ClientMessage::FrameAck { pane: pane.id, seq });
    client.acknowledge = true;
    client.wait_screen(pane.id, "the final screen", |text| {
        text.contains("the-42-end")
    });
    assert_eq!(client.frames[&pane.id] - before, 2);
}

#[test]
fn search_and_copy_happen_on_the_server() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.create(spec(Some(&[
        "/bin/sh",
        "-c",
        "echo hay needle hay; sleep 300",
    ])));
    client.attach(pane.id, false).unwrap();
    client.wait_screen(pane.id, "output", |text| text.contains("needle"));

    let query = SearchQuery {
        pattern: "NEEDLE".to_owned(),
        regex: false,
        case_sensitive: false,
        backwards: false,
    };
    let search = Request::Search {
        pane: pane.id,
        query: Some(query),
    };
    assert_eq!(client.request(search), Ok(Response::Found(true)));
    client.wait_for("the highlighted match", |event| match event {
        Event::Frame { update, .. } => (update.matches.len() == 1).then_some(()),
        _ => None,
    });
    assert_eq!(
        client.request(Request::CopySelection { pane: pane.id }),
        Ok(Response::Text(Some("needle".to_owned())))
    );

    // Only the holder may look.
    let mut other = sandbox.connect("other");
    assert_eq!(
        other.request(Request::CopySelection { pane: pane.id }),
        Err(Error::NotAttached)
    );
}

#[test]
fn a_new_pane_can_start_where_another_one_is() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let first = client.shell();
    client.type_text(first.id, "cd /usr/share\r");
    client.wait_for("the new directory", |event| match event {
        Event::PaneChanged(info) => (info.cwd.as_deref() == Some("/usr/share")).then_some(()),
        _ => None,
    });

    let second = client.create(rttx_proto::message::PaneSpec {
        like: Some(first.id),
        ..spec(None)
    });
    client.attach(second.id, false).unwrap();
    client.type_text(second.id, "pwd\r");
    client.wait_screen(second.id, "the same directory", |text| {
        text.contains("\n/usr/share\n")
    });
}

#[test]
fn a_client_of_another_generation_learns_the_servers_and_gets_nothing_else() {
    let sandbox = Sandbox::new();
    for protocol in [PROTOCOL_VERSION + 1, PROTOCOL_VERSION - 1] {
        let mut client = sandbox.raw();
        let id = client.id;
        let server = client.introduce(&Hello {
            protocol,
            build: "from another time".to_owned(),
            name: "time traveller".to_owned(),
            id,
        });
        assert_eq!(server.protocol, PROTOCOL_VERSION);
        client.send(&ClientMessage::request(1, Request::ListPanes));
        assert_eq!(client.next_message(), None, "the connection is closed");
    }
}

/// The first bytes a client sends are the same in every version there ever
/// was and will be: it is how a client learns what it has reached, and
/// how it replaces what it cannot talk to. These are the bytes of the very
/// first build; whatever comes after the fields it had is passed over.
#[test]
fn the_introduction_of_any_version_is_understood() {
    let sandbox = Sandbox::new();
    let mut hello = vec![0x00];
    hello.extend(b"RTTX");
    hello.push(0x02);
    hello.push(13);
    hello.extend(b"2.0.0-alpha.1");
    hello.push(4);
    hello.extend(b"desk");
    hello.push(16);
    hello.extend([7; 16]);

    for more in [&b""[..], b"what a later version adds to its introduction"] {
        let mut client = sandbox.raw();
        client.send_body(&[&hello[..], more].concat());
        let server = client.read_hello();
        assert_eq!(server.protocol, PROTOCOL_VERSION);
        assert_eq!(server.build, env!("CARGO_PKG_VERSION"));
    }
}

#[test]
fn what_a_newer_client_says_that_the_server_does_not_know_does_no_harm() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let pane = client.shell();

    // A request of a kind added later is answered, so that the client is
    // not left waiting: it cannot be done here.
    let request = cbor::to_vec(&ClientMessage::request(77, Request::ListPanes)).unwrap();
    for newer in cbor::future::with_new_variants(&request)
        .into_iter()
        .skip(1)
    {
        client.send_body(&newer);
        assert_eq!(
            client.next_message(),
            Some(ServerMessage::Response {
                id: 77,
                result: Err(Error::Unsupported)
            })
        );
    }
    // A message of a kind added later is passed over.
    client.send_body(&cbor::future::with_new_variants(&request)[0]);
    // So is a key that this server has no name for: it is not typed.
    let key = cbor::to_vec(&ClientMessage::Input {
        pane: pane.id,
        input: Input::Paste("x".to_owned()),
    })
    .unwrap();
    for newer in cbor::future::with_new_variants(&key) {
        client.send_body(&newer);
    }
    // More said in a message that is known changes nothing about it.
    let asked = cbor::to_vec(&ClientMessage::request(78, Request::ListPanes)).unwrap();
    for newer in cbor::future::with_new_fields(&asked) {
        client.send_body(&newer);
        match client.next_message() {
            Some(ServerMessage::Response { id: 78, result }) => {
                assert!(matches!(result, Ok(Response::Panes(panes)) if panes.len() == 1));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    // The connection and the pane are as they were.
    client.type_text(pane.id, "echo still-here\r");
    client.wait_screen(pane.id, "a working shell", |text| {
        text.contains("still-here\n")
    });
}

#[test]
fn a_client_changes_the_settings_it_names_and_no_others() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let rules = vec![RerunRule {
        pattern: "^top$".to_owned(),
        command: "top".to_owned(),
    }];
    let set = |client: &mut support::Client, config| {
        assert_eq!(
            client.request(Request::SetConfig(config)),
            Ok(Response::Done)
        );
    };
    set(
        &mut client,
        ServerConfig {
            rerun_rules: Some(rules.clone()),
            scrollback_lines: None,
        },
    );
    // An older client, which does not know of the rules, sets what it knows.
    set(
        &mut client,
        ServerConfig {
            scrollback_lines: Some(123),
            rerun_rules: None,
        },
    );
    set(&mut client, ServerConfig::default());
    let both = ServerConfig {
        scrollback_lines: Some(123),
        rerun_rules: Some(rules),
    };
    assert_eq!(
        client.request(Request::GetConfig),
        Ok(Response::Config(both.clone()))
    );

    // And they are kept.
    assert_eq!(
        client.request(Request::Shutdown { kill_panes: true }),
        Ok(Response::Done)
    );
    client.wait_closed();
    let mut client = sandbox.connect("laptop");
    assert_eq!(
        client.request(Request::GetConfig),
        Ok(Response::Config(both))
    );
}

#[test]
fn a_rule_that_cannot_work_is_refused() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("laptop");
    let rules = vec![RerunRule {
        pattern: "(".to_owned(),
        command: "x".to_owned(),
    }];
    let config = ServerConfig {
        rerun_rules: Some(rules),
        ..ServerConfig::default()
    };
    assert!(matches!(
        client.request(Request::SetConfig(config)),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        client.request(Request::GetConfig),
        Ok(Response::Config(ServerConfig {
            scrollback_lines: Some(20_000),
            rerun_rules: Some(Vec::new()),
        }))
    );
}

#[test]
fn the_server_can_be_inspected_and_stopped_from_a_shell() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.command(&["list"]), "The server is not running.\n");
    assert_eq!(sandbox.command(&["stop"]), "The server is not running.\n");
    assert!(
        !sandbox.home().join("run/server.sock").exists(),
        "asking does not start one"
    );

    let mut client = sandbox.connect("laptop");
    assert_eq!(sandbox.command(&["list"]), "No panes.\n");
    let pane = client.shell();
    let shell = pid_of(&pane);
    client.type_text(pane.id, "echo before-the-stop\r");
    client.wait_screen(pane.id, "output", |text| text.contains("before-the-stop\n"));
    let listed = sandbox.command(&["list"]);
    assert!(
        listed.starts_with(&format!("{}  running, pid {shell}  [laptop]", pane.id)),
        "{listed}"
    );

    assert_eq!(sandbox.command(&["stop"]), "The server has stopped.\n");
    assert!(
        !sandbox.home().join("run/server.sock").exists(),
        "a server that has stopped lets nobody in"
    );
    client.wait_for("the notice", |event| {
        matches!(event, Event::Stopping(Some(StopReason::Shutdown))).then_some(())
    });
    client.wait_closed();
    eventually("the shell to end", || !alive(shell));

    // The pane was saved, and the next start brings it back.
    let mut client = sandbox.connect_as("laptop", client.id);
    client.attach(pane.id, false).unwrap();
    client.wait_screen(pane.id, "the old output", |text| {
        text.contains("before-the-stop\n")
    });

    assert_eq!(
        sandbox.command(&["stop", "--close-panes"]),
        "The server has stopped.\n"
    );
    client.wait_closed();
    let mut client = sandbox.connect("laptop");
    assert_eq!(client.panes(), vec![]);
}

#[test]
fn a_line_that_is_erased_and_written_again_is_not_shown_erased() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.connect("client");
    // What a program does to show how far it is: back up a line, erase
    // it, write it anew, with a moment between the steps. `read` waits
    // here, for something to be typed, without starting a program.
    let program = "printf 'step 0 of 200\\n'; i=0; \
        while [ $i -lt 200 ]; do i=$((i+1)); \
        printf '\\033[1A\\033[2K'; read -t 0.0005; \
        printf 'step %s of 200 ====\\n' $i; read -t 0.005; \
        done; echo do\"\"ne; exec sleep 60";
    let pane = client.create(spec(Some(&["/bin/bash", "-c", program])));
    client.attach(pane.id, false).unwrap();
    let seen = std::cell::Cell::new(0_u32);
    let erased = std::cell::Cell::new(0_u32);
    client.wait_screen(pane.id, "the end of the program", |text| {
        if text.contains("step") || text.contains("done") {
            seen.set(seen.get() + 1);
        } else if seen.get() > 0 {
            erased.set(erased.get() + 1);
        }
        text.contains("done")
    });
    let (seen, erased) = (seen.get(), erased.get());
    assert!(seen > 20, "only {seen} frames");
    // A computer with much else to do may keep the program waiting
    // between two steps for longer than any terminal waits.
    assert!(
        erased <= 2,
        "{erased} frames with the line erased, {seen} with it"
    );
}
