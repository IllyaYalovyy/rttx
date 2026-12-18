//! A daemon restart must leave panes usable when a saved working directory can
//! no longer be entered, such as a permission-000 mountpoint left behind until
//! its contents are copied back.
//!
//! Permission bits do not bind root, so a root test runner (the CI container)
//! starts the daemon as `nobody`.

mod common;

use common::restart::{Sandbox, run_in_pane, stop_daemon};
use common::*;
use std::fs::Permissions;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Restores a directory's permissions so the sandbox can be removed.
struct Locked(PathBuf);

impl Locked {
    fn lock(dir: &Path) -> Self {
        std::fs::set_permissions(dir, Permissions::from_mode(0o000)).unwrap();
        Self(dir.to_path_buf())
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, Permissions::from_mode(0o755));
    }
}

fn pane<'a>(
    snapshot: &'a rttx_proto::v3::WorkspaceSnapshot,
    pane_id: &[u8],
) -> &'a rttx_proto::v3::PaneSnapshot {
    snapshot.panes.iter().find(|pane| pane.pane_id == pane_id).expect("pane survives restart")
}

#[tokio::test]
async fn restart_gives_pane_of_inaccessible_mountpoint_a_shell_in_home() {
    let sandbox = Sandbox::new();
    let home = sandbox.path("home").to_str().unwrap().to_string();
    let mountpoint = sandbox.create_dir("Projects");
    let saved = mountpoint.to_str().unwrap();
    let accessible = sandbox.create_dir("accessible").to_str().unwrap().to_string();

    let (daemon, mut client) = sandbox.start_daemon().await;
    let runtime_id =
        create_workspace(&mut client, "mountpoints", rttx_proto::v3::WorkspacePolicy::Persistent)
            .await;
    let stranded = create_pane_with_cwd(&mut client, &runtime_id, Some(saved.to_string())).await;
    let unaffected = create_pane_with_cwd(&mut client, &runtime_id, Some(accessible.clone())).await;
    let before = attach_rw(&mut client, &runtime_id).await;
    // Wait for the prompt after the output: restore drops an unfinished line.
    run_in_pane(
        &mut client,
        &runtime_id,
        &stranded,
        "PS1='idle''> '; echo BEFORE_$((40+2))",
        "idle> ",
    )
    .await;
    stop_daemon(daemon).await;

    let _locked = Locked::lock(&mountpoint);

    let (daemon, mut client) = sandbox.start_daemon().await;
    let after = attach_rw(&mut client, &runtime_id).await;

    assert_eq!(after.tree, before.tree, "layout and pane identities must survive");
    let restored = pane(&after, &stranded);
    assert_eq!(restored.exit_status, None, "the pane must have a live shell");
    assert_eq!(restored.cwd, home);
    let screen = String::from_utf8_lossy(&restored.scrollback_tail);
    assert!(screen.contains("BEFORE_42"), "scrollback lost: {screen}");
    assert!(
        screen.contains(&format!(
            "Saved directory {saved} is unavailable: permission denied. \
             This shell started in your home directory {home}."
        )),
        "notice missing: {screen}"
    );
    run_in_pane(
        &mut client,
        &runtime_id,
        &stranded,
        "echo \"AFTER_$((40+2)) in $PWD\"",
        &format!("AFTER_42 in {home}\r\n"),
    )
    .await;

    let kept = pane(&after, &unaffected);
    assert_eq!(kept.cwd, accessible);
    assert!(!String::from_utf8_lossy(&kept.scrollback_tail).contains("[rttx]"));
    run_in_pane(
        &mut client,
        &runtime_id,
        &unaffected,
        "echo \"KEPT_$((40+2)) in $PWD\"",
        &format!("KEPT_42 in {accessible}\r\n"),
    )
    .await;

    let mode = std::fs::metadata(&mountpoint).expect("mountpoint must remain").mode();
    assert_eq!(mode & 0o7777, 0o000, "restore must not touch the saved directory");
    stop_daemon(daemon).await;
}
