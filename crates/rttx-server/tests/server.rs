//! The server as a client sees it, with real shells on real terminals.

#![allow(clippy::panic, clippy::unwrap_used, reason = "helpers shared by tests")]

mod support;

use std::time::Duration;

use pretty_assertions::assert_eq;
use rttx_proto::PROTOCOL_VERSION;
use rttx_proto::input::{Input, Mods};
use rttx_proto::message::{
    ClientMessage, DetachReason, Error, Event, Hello, PaneStatus, Request, RerunRule, Response,
    SearchQuery, ServerConfig, ServerMessage, StopReason,
};
use rttx_proto::screen::Size;
use rustix::process::Signal;
use support::{Sandbox, alive, eventually, kill, parent, spec};

fn pid_of(status: &PaneStatus) -> u32 {
    match status {
        PaneStatus::Running { pid } => *pid,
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

    client.type_text(pane.id, "cd /tmp && sleep 300\r");
    client.wait_for("the running command", |event| match event {
        Event::PaneChanged(info) => info
            .command
            .as_deref()
            .filter(|c| c.contains("sleep 300"))
            .map(drop),
        _ => None,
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
    assert!(matches!(reason, DetachReason::TakenOver(by) if by.name == "work"));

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
    let shell = pid_of(&pane.status);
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
    assert_eq!(
        pid_of(&listed[0].status),
        shell,
        "the same shell is still running"
    );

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
    let shell = pid_of(&pane.status);
    let worker = worker_pid(&mut client);
    let keeper = parent(worker);
    client.type_text(pane.id, "echo before-the-upgrade\r");
    client.wait_screen(pane.id, "output", |text| {
        text.contains("before-the-upgrade\n")
    });

    client.send(&ClientMessage::Replace);
    client.wait_for("the notice", |event| {
        matches!(event, Event::Stopping(StopReason::Upgrade)).then_some(())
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
    assert_eq!(pid_of(&client.panes()[0].status), shell);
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
    let shell = pid_of(&pane.status);
    let worker = worker_pid(&mut client);

    let mut newer = sandbox.raw();
    newer.send(&ClientMessage::Hello(Hello {
        magic: rttx_proto::MAGIC,
        protocol: PROTOCOL_VERSION + 1,
        build: "from the future".to_owned(),
        name: "time traveller".to_owned(),
        id: newer.id,
    }));
    assert!(matches!(
        newer.next_message(),
        Some(ServerMessage::Hello(_))
    ));
    newer.send(&ClientMessage::Replace);
    assert_eq!(newer.next_message(), None, "the connection is closed");
    client.wait_closed();

    let mut client = sandbox.connect_as("laptop", client.id);
    assert_ne!(worker_pid(&mut client), worker);
    assert_eq!(pid_of(&client.panes()[0].status), shell);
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
        rerun_rules: rules,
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

    power_cut(
        &mut client,
        &[pid_of(&resumed.status), pid_of(&idle.status)],
    );

    let mut client = sandbox.connect_as("laptop", client.id);
    assert_eq!(
        client.request(Request::GetConfig),
        Ok(Response::Config(config))
    );
    let listed = client.panes();
    assert_eq!(listed.len(), 2);
    for pane in &listed {
        assert_ne!(pid_of(&pane.status), 0);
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
    let shell = pid_of(&pane.status);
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
    assert_ne!(pid_of(&listed[0].status), shell, "a new shell was started");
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
        Event::PaneChanged(info) if !matches!(info.status, PaneStatus::Running { .. }) => {
            Some((info.status.clone(), info.attention))
        }
        _ => None,
    });
    assert_eq!(
        status,
        (
            PaneStatus::Exited {
                code: Some(3),
                signal: None
            },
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
    assert_eq!(reason, DetachReason::Closed);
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
    let shell = pid_of(&pane.status);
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
fn a_client_of_another_version_learns_the_servers_and_gets_nothing_else() {
    let sandbox = Sandbox::new();
    let mut client = sandbox.raw();
    client.send(&ClientMessage::Hello(Hello {
        magic: rttx_proto::MAGIC,
        protocol: PROTOCOL_VERSION + 1,
        build: "from the future".to_owned(),
        name: "time traveller".to_owned(),
        id: client.id,
    }));
    match client.next_message() {
        Some(ServerMessage::Hello(hello)) => assert_eq!(hello.protocol, PROTOCOL_VERSION),
        other => panic!("expected the server's hello, got {other:?}"),
    }
    client.send(&ClientMessage::Request {
        id: 1,
        request: Request::ListPanes,
    });
    assert_eq!(client.next_message(), None, "the connection is closed");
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
        rerun_rules: rules,
        ..ServerConfig::default()
    };
    assert!(matches!(
        client.request(Request::SetConfig(config)),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        client.request(Request::GetConfig),
        Ok(Response::Config(ServerConfig::default()))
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
    let shell = pid_of(&pane.status);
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
        matches!(event, Event::Stopping(StopReason::Shutdown)).then_some(())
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
