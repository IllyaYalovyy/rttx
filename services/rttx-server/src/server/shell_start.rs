//! Giving a pane that has no shell a new one: when the daemon restores its
//! workspaces after a restart, and when a client retries a pane whose shell
//! failed to start.

use super::{Server, pane_spawn_parts, short_id, spawn_pty_read_loop};
use crate::engine::PaneSpawnConfig;
use crate::protocol;
use crate::pty::PtyError;
use rttx_proto::{bytes_to_uuid, v3};
use std::sync::Arc;
use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;

/// What came of trying to give a pane a shell.
enum ShellStart {
    /// A new shell is running.
    Started { revision: u64 },
    /// The pane's shell was already running, so nothing was started.
    AlreadyRunning { revision: u64 },
    /// The shell could not be started; the pane records why.
    Failed { error: String, revision: u64 },
}

/// The client asking for a failed pane to be tried again.
#[derive(Clone, Copy)]
struct Retry {
    client_id: Uuid,
    size: Option<(u16, u16)>,
    dark_background: bool,
}

type Refusal = (v3::ErrorKind, &'static str);

/// A `PaneShellStatus` event for the clients that did not ask for the retry.
fn shell_status_push(
    runtime_id: Uuid,
    pane_id: Uuid,
    error: Option<String>,
    revision: u64,
) -> v3::ServerEnvelope {
    rttx_proto::v3_envelope::build_push_envelope(v3::server_envelope::Payload::PaneShellStatus(
        protocol::v3_pane_shell_status(runtime_id, pane_id, error, revision),
    ))
}

/// Start a shell for one pane. `retry` is `None` while the daemon restores
/// its workspaces, when every pane gets a new shell.
///
/// The check that the pane still needs a shell, the spawn and the
/// registration of the new PTY happen under one hold of the server lock, so
/// concurrent requests for a pane can never leave it with two shells.
#[allow(clippy::significant_drop_tightening, clippy::too_many_lines)]
async fn start_pane_shell(
    server: &Arc<Mutex<Server>>,
    runtime_id: Uuid,
    pane_id: Uuid,
    retry: Option<Retry>,
    metrics: &Arc<crate::metrics::DaemonMetrics>,
) -> Result<ShellStart, Refusal> {
    const NO_WORKSPACE: Refusal = (v3::ErrorKind::WorkspaceNotFound, "workspace not found");
    const NO_PANE: Refusal = (v3::ErrorKind::PaneNotFound, "pane not found");

    // Checking the saved directory touches the filesystem, which may block,
    // so it happens before the locks are taken for the spawn.
    let saved_cwd = {
        let s = crate::instrument::lock_server(server, metrics).await;
        let rt_lock = s.workspaces.get(&runtime_id).ok_or(NO_WORKSPACE)?;
        let rt = crate::instrument::lock_workspace(rt_lock, metrics).await;
        rt.panes.get(&pane_id).ok_or(NO_PANE)?.cwd.clone()
    };
    let fallback = saved_cwd.as_deref().and_then(|saved| {
        crate::restore_cwd::fallback_for(saved, crate::pty::home_dir().as_deref())
    });

    let mut s = crate::instrument::lock_server(server, metrics).await;
    let rt_lock = s.workspaces.get(&runtime_id).cloned().ok_or(NO_WORKSPACE)?;
    let mut rt = crate::instrument::lock_workspace(&rt_lock, metrics).await;
    if let Some(retry) = retry
        && !rt.client_has_write_access(retry.client_id)
    {
        return Err((
            v3::ErrorKind::OwnershipConflict,
            "workspace is currently owned by another client",
        ));
    }
    let pane = rt.panes.get(&pane_id).ok_or(NO_PANE)?;
    if retry.is_some() && pane.startup_error.is_none() {
        if pane.is_exited() {
            return Err((v3::ErrorKind::InvalidArgument, "pane has no shell startup failure"));
        }
        return Ok(ShellStart::AlreadyRunning { revision: rt.revision() });
    }

    let (cols, rows) = retry
        .and_then(|retry| {
            let reported = s.client_pane_sizes.values().filter_map(|m| m.get(&pane_id).copied());
            protocol::min_client_pane_size(reported).or(retry.size)
        })
        .unwrap_or((pane.cols, pane.rows));
    let (command, env) = pane_spawn_parts(
        &s.os.state_dir(),
        runtime_id,
        pane_id,
        pane.no_persist,
        retry.is_none_or(|retry| retry.dark_background),
    );
    let cwd = fallback.as_ref().map(|f| f.cwd.clone()).or_else(|| pane.cwd.clone());
    let config = PaneSpawnConfig { command, cwd, env, cols, rows };
    let workspace_name = rt.name.clone();
    let label = format!("\"{workspace_name}\" ({})", short_id(runtime_id));
    let pane_short = short_id(pane_id);
    let others: Vec<Uuid> = rt
        .attached_clients
        .keys()
        .copied()
        .filter(|id| retry.is_some_and(|retry| retry.client_id != *id))
        .collect();
    let attached: Vec<Uuid> = rt.attached_clients.keys().copied().collect();

    let pty = match s.engine.spawn_pane(pane_id, &config) {
        Ok(pty) => pty,
        Err(e) => {
            let shell =
                config.command.first().cloned().unwrap_or_else(crate::shell_init::user_shell);
            let cause = match &e {
                PtyError::Pty(cause) => cause.to_string(),
                PtyError::Io(cause) => cause.to_string(),
            };
            let error = format!("{shell}: {cause}");
            let attempt = if retry.is_some() { "restart shell of" } else { "reconstruct" };
            tracing::error!("Failed to {attempt} pane {pane_short} in workspace {label}: {error}");
            let revision =
                rt.set_pane_startup_error(pane_id, Some(error.clone())).ok_or(NO_PANE)?;
            drop(rt);
            let push = shell_status_push(runtime_id, pane_id, Some(error.clone()), revision);
            s.broadcast_to_clients(others, None, &push);
            return Ok(ShellStart::Failed { error, revision });
        }
    };
    let child_pid = pty.pid();
    let (reader, writer, child) = pty.into_parts();
    let (kill_tx, kill_rx) = oneshot::channel();

    rt.set_pane_startup_error(pane_id, None);
    rt.resize_pane(pane_id, cols, rows);
    // What the attached clients have to be told besides the status itself.
    let mut pushes = Vec::new();
    if let Some(pane) = rt.panes.get_mut(&pane_id) {
        pane.child_pid = child_pid;
        // Before the read loop starts, so the notice precedes anything the
        // new shell prints.
        if let Some(fallback) = &fallback {
            tracing::warn!(
                "Saved directory of pane {pane_short} in workspace {label} is unavailable; shell started in {}",
                fallback.cwd,
            );
            pane.apply_cwd_fallback(fallback);
            pushes.push(protocol::v3_delta(
                runtime_id,
                pane_id,
                bytes::Bytes::from(fallback.notice.clone().into_bytes()),
                pane.output_seq,
            ));
            if let Some(revision) = rt.set_pane_cwd(pane_id, &fallback.cwd) {
                pushes.push(protocol::v3_cwd_changed(
                    runtime_id,
                    pane_id,
                    fallback.cwd.clone(),
                    revision,
                ));
            }
            if let Some(name) = rt.refresh_auto_name() {
                pushes.push(rttx_proto::v3_snapshot::build_workspace_renamed_push(
                    runtime_id,
                    name,
                    rt.revision(),
                    false,
                ));
            }
        }
    }
    let revision = rt.revision();
    drop(rt);

    s.pty_writers.insert(pane_id, Arc::new(tokio::sync::Mutex::new(writer)));
    s.pty_kill_senders.insert(pane_id, kill_tx);
    for push in &pushes {
        s.broadcast_to_clients(attached.iter().copied(), None, push);
    }
    let status = shell_status_push(runtime_id, pane_id, None, revision);
    s.broadcast_to_clients(others, None, &status);
    spawn_pty_read_loop(
        Arc::clone(server),
        runtime_id,
        pane_id,
        &workspace_name,
        reader,
        child,
        kill_rx,
        Arc::clone(metrics),
        Arc::clone(&s.ring),
    );
    let done = if retry.is_some() { "Restarted shell of" } else { "Reconstructed" };
    tracing::info!("{done} pane {pane_short} in workspace {label}");
    Ok(ShellStart::Started { revision })
}

impl Server {
    /// Give a restored pane its shell. A failure is recorded on the pane,
    /// which clients see when they attach.
    pub(super) async fn start_restored_shell(
        server: &Arc<Mutex<Self>>,
        runtime_id: Uuid,
        pane_id: Uuid,
        metrics: &Arc<crate::metrics::DaemonMetrics>,
    ) {
        if let Err((_, reason)) = start_pane_shell(server, runtime_id, pane_id, None, metrics).await
        {
            tracing::error!(
                "Failed to reconstruct pane {} in workspace {}: {reason}",
                short_id(pane_id),
                short_id(runtime_id)
            );
        }
    }

    /// Handle `RetryPaneShell`.
    pub(super) async fn handle_v3_retry_pane_shell(
        server: &Arc<Mutex<Self>>,
        client_id: Uuid,
        request_id: u64,
        req: v3::RetryPaneShell,
        metrics: &Arc<crate::metrics::DaemonMetrics>,
    ) -> Option<v3::ServerEnvelope> {
        let err = |kind, msg: &str| {
            Some(rttx_proto::v3_error::build_error_response(
                request_id,
                rttx_proto::v3_error::build_error(kind, msg, "RetryPaneShell"),
            ))
        };
        let Ok(runtime_id) = bytes_to_uuid(&req.runtime_id) else {
            return err(v3::ErrorKind::InvalidArgument, "invalid workspace id");
        };
        let Ok(pane_id) = bytes_to_uuid(&req.pane_id) else {
            return err(v3::ErrorKind::InvalidArgument, "invalid pane id");
        };
        let cols = u16::try_from(req.cols).ok().filter(|cols| *cols > 0);
        let rows = u16::try_from(req.rows).ok().filter(|rows| *rows > 0);
        let retry = Retry {
            client_id,
            size: cols.zip(rows),
            dark_background: req.dark_background.unwrap_or(true),
        };
        let (startup_error, revision) =
            match start_pane_shell(server, runtime_id, pane_id, Some(retry), metrics).await {
                Ok(ShellStart::Started { revision } | ShellStart::AlreadyRunning { revision }) => {
                    (None, revision)
                }
                Ok(ShellStart::Failed { error, revision }) => (Some(error), revision),
                Err((kind, reason)) => return err(kind, reason),
            };
        Some(rttx_proto::v3_envelope::build_response_envelope(
            request_id,
            v3::server_envelope::Payload::PaneShellStatus(protocol::v3_pane_shell_status(
                runtime_id,
                pane_id,
                startup_error,
                revision,
            )),
        ))
    }
}
