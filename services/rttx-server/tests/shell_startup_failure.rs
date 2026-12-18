//! A pane whose shell cannot start after a daemon restart says why, keeps its
//! scrollback, and can be tried again without disturbing anything else.

mod common;

use common::restart::{Sandbox, run_in_pane, stop_daemon};
use common::*;
use rttx_proto::v3;
use rttx_proto::v3::client_envelope::Command;
use rttx_proto::v3::server_envelope::Payload;
use std::fs::Permissions;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

/// Point the daemon's `$SHELL`, a symlink, at `target`, or remove it.
fn install_shell(shell: &Path, target: Option<&Path>) {
    let _ = std::fs::remove_file(shell);
    if let Some(target) = target {
        symlink(target, shell).unwrap();
    }
}

fn retry(runtime_id: &[u8], pane_id: &[u8]) -> Command {
    Command::RetryPaneShell(v3::RetryPaneShell {
        runtime_id: runtime_id.to_vec(),
        pane_id: pane_id.to_vec(),
        cols: 90,
        rows: 20,
        dark_background: Some(true),
    })
}

fn status(reply: v3::ServerEnvelope) -> v3::PaneShellStatus {
    match reply.payload {
        Some(Payload::PaneShellStatus(status)) => status,
        other => panic!("expected PaneShellStatus, got {other:?}"),
    }
}

fn pane<'a>(snapshot: &'a v3::WorkspaceSnapshot, pane_id: &[u8]) -> &'a v3::PaneSnapshot {
    snapshot.panes.iter().find(|pane| pane.pane_id == pane_id).expect("pane is kept")
}

/// Number of live processes whose parent is `parent`: the daemon's shells.
fn child_count(parent: u32) -> usize {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let stat = std::fs::read_to_string(entry.ok()?.path().join("stat")).ok()?;
            let after_name = &stat[stat.rfind(')')? + 1..];
            after_name.split_whitespace().nth(1)?.parse::<u32>().ok()
        })
        .filter(|ppid| *ppid == parent)
        .count()
}

#[tokio::test]
async fn failed_shell_is_reported_and_can_be_retried_in_place() {
    let mut sandbox = Sandbox::new();
    sandbox.shell = sandbox.path("shell");
    let working_shell = Path::new("/bin/sh");
    install_shell(&sandbox.shell, Some(working_shell));
    let not_executable = sandbox.path("home").join("not-executable");
    std::fs::write(&not_executable, "").unwrap();
    std::fs::set_permissions(&not_executable, Permissions::from_mode(0o644)).unwrap();

    let (daemon, mut client) = sandbox.start_daemon().await;
    let runtime_id =
        create_workspace(&mut client, "startup", v3::WorkspacePolicy::Persistent).await;
    let first = create_pane(&mut client, &runtime_id).await;
    attach_rw(&mut client, &runtime_id).await;
    let second = split_pane(&mut client, &runtime_id, &first, v3::PaneSplitAxis::Vertical, 0.5)
        .await
        .new_pane_id;
    for (pane_id, marker) in [(&first, "FIRST"), (&second, "SECOND")] {
        // Wait for the prompt after the output: restore drops an unfinished line.
        let line = format!("PS1='idle''> '; echo {marker}_$((40+2))");
        run_in_pane(&mut client, &runtime_id, pane_id, &line, "idle> ").await;
    }
    let before = attach_rw(&mut client, &runtime_id).await;
    stop_daemon(daemon).await;

    // Neither pane can start a shell.
    install_shell(&sandbox.shell, None);
    let (daemon, mut client) = sandbox.start_daemon().await;
    for _ in 0..2 {
        // Attaching, then reattaching.
        let attached = attach_rw(&mut client, &runtime_id).await;
        assert_eq!(attached.tree, before.tree);
        for (pane_id, marker) in [(&first, "FIRST_42"), (&second, "SECOND_42")] {
            let failed = pane(&attached, pane_id);
            let cause = failed.startup_error.as_deref().expect("failure is reported");
            assert!(cause.contains(sandbox.shell.to_str().unwrap()), "{cause}");
            assert!(cause.contains("No such file"), "{cause}");
            assert_eq!(failed.exit_status, Some(-1));
            let screen = String::from_utf8_lossy(&failed.scrollback_tail);
            assert!(screen.contains(marker), "scrollback lost: {screen}");
        }
        client
            .request(Command::DetachWorkspace(v3::DetachWorkspace {
                runtime_id: runtime_id.clone(),
            }))
            .await;
    }
    // Further restarts without a shell lose none of what is left to show.
    let shown = attach_rw(&mut client, &runtime_id).await;
    stop_daemon(daemon).await;
    let (daemon, mut client) = sandbox.start_daemon().await;
    let daemon_pid = daemon.id().unwrap();
    let attached = attach_rw(&mut client, &runtime_id).await;
    for pane_id in [&first, &second] {
        assert_eq!(
            String::from_utf8_lossy(&pane(&attached, pane_id).scrollback_tail),
            String::from_utf8_lossy(&pane(&shown, pane_id).scrollback_tail),
        );
    }
    assert_eq!(child_count(daemon_pid), 0);

    // A retry that fails again reports the new cause and can be repeated.
    install_shell(&sandbox.shell, Some(&not_executable));
    let failed = status(client.request(retry(&runtime_id, &first)).await);
    let cause = failed.startup_error.expect("retry still fails");
    assert!(cause.contains("Permission denied"), "{cause}");
    let attached = attach_rw(&mut client, &runtime_id).await;
    assert_eq!(pane(&attached, &first).startup_error, Some(cause));
    assert_eq!(child_count(daemon_pid), 0);

    // Once the cause is cleared, repeated requests start exactly one shell.
    install_shell(&sandbox.shell, Some(working_shell));
    let mut pending = Vec::new();
    for _ in 0..5 {
        pending.push(client.send_cmd(retry(&runtime_id, &first)).await);
    }
    while !pending.is_empty() {
        let reply = client.recv().await;
        if let Some(index) = pending.iter().position(|id| *id == reply.request_id) {
            pending.remove(index);
            assert_eq!(status(reply).startup_error, None);
        }
    }
    assert_eq!(child_count(daemon_pid), 1);
    run_in_pane(
        &mut client,
        &runtime_id,
        &first,
        "PS1='idle''> '; echo \"RECOVERED_$((40+2)) pid $$ end\"; stty size",
        "20 90",
    )
    .await;

    let attached = attach_rw(&mut client, &runtime_id).await;
    assert_eq!(attached.tree, before.tree, "layout and pane identities must survive");
    let recovered = pane(&attached, &first);
    assert_eq!(recovered.startup_error, None);
    assert_eq!(recovered.exit_status, None);
    let screen = String::from_utf8_lossy(&recovered.scrollback_tail);
    assert!(screen.contains("FIRST_42"), "scrollback lost: {screen}");
    assert!(screen.contains("RECOVERED_42"), "{screen}");
    let first_shell = screen
        .split("RECOVERED_42 pid ")
        .nth(1)
        .and_then(|rest| rest.split(" end").next())
        .expect("shell pid")
        .to_string();
    assert!(pane(&attached, &second).startup_error.is_some(), "only the retried pane changes");

    // Retrying the other pane leaves the recovered one running.
    let second_status = status(client.request(retry(&runtime_id, &second)).await);
    assert_eq!(second_status.startup_error, None);
    run_in_pane(&mut client, &runtime_id, &second, "echo \"OTHER_$((40+2))\"", "OTHER_42\r\n")
        .await;
    run_in_pane(
        &mut client,
        &runtime_id,
        &first,
        "echo \"STILL $$ here\"",
        &format!("STILL {first_shell} here"),
    )
    .await;
    assert_eq!(child_count(daemon_pid), 2);
    stop_daemon(daemon).await;
}

#[tokio::test]
async fn retry_needs_write_access_and_tells_other_attached_clients() {
    let mut sandbox = Sandbox::new();
    sandbox.shell = sandbox.path("shell");
    install_shell(&sandbox.shell, Some(Path::new("/bin/sh")));

    let (daemon, mut client) = sandbox.start_daemon().await;
    let runtime_id =
        create_workspace(&mut client, "readers", v3::WorkspacePolicy::Persistent).await;
    let pane_id = create_pane(&mut client, &runtime_id).await;
    stop_daemon(daemon).await;

    install_shell(&sandbox.shell, None);
    let (daemon, mut owner) = sandbox.start_daemon().await;
    attach_rw(&mut owner, &runtime_id).await;
    let socket = sandbox.path("run").join("rttx-server/v1/rttx-server.sock");
    let mut reader = TestClient::connect(&socket).await;
    reader.handshake().await;
    reader
        .request(Command::AttachWorkspace(v3::AttachWorkspace {
            runtime_id: runtime_id.clone(),
            attach_mode: v3::WorkspaceAttachMode::ReadOnly as i32,
        }))
        .await;

    install_shell(&sandbox.shell, Some(Path::new("/bin/sh")));
    match reader.request(retry(&runtime_id, &pane_id)).await.payload {
        Some(Payload::Error(error)) => {
            assert_eq!(error.kind(), v3::ErrorKind::OwnershipConflict);
        }
        other => panic!("a reader must not start shells, got {other:?}"),
    }
    assert_eq!(child_count(daemon.id().unwrap()), 0);

    assert_eq!(status(owner.request(retry(&runtime_id, &pane_id)).await).startup_error, None);
    let told = reader.recv_matching(|payload| matches!(payload, Payload::PaneShellStatus(_))).await;
    assert_eq!(told.request_id, 0);
    assert_eq!(status(told).startup_error, None);
    stop_daemon(daemon).await;
}
