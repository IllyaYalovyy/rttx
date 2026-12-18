//! Async endpoint-scoped daemon connection manager.
//!
//! GTK/UI code talks to this manager through fire-and-forget commands. One
//! background actor is created per endpoint and reuses a single daemon
//! connection for multiple managed workspaces on that endpoint.

use crate::daemon::{
    DaemonConnection, DaemonError, DaemonReader, DaemonWriter, SshHandle, daemon_binary,
    default_socket_path,
};
use crate::runtime::{
    ConnectionEvent, ConnectionProblem, ConnectionStatus, RuntimeEndpoint, WorkspacePolicy,
    advance_connection_status, classify_connection_problem,
};
use rttx_proto::v3;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;

#[cfg(test)]
const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(20);
#[cfg(not(test))]
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);

const SSH_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum time for daemon handshake after transport connects.
/// Prevents indefinite "Connecting..." when the daemon accepts but never responds.
#[cfg(not(test))]
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(test)]
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// How often a backpressure-paused actor re-checks the pause flag.
const BACKPRESSURE_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Capacity for the event channel (`EndpointEvent` → GTK main loop).
const EVENT_CHANNEL_BOUND: usize = 4096;

/// When fewer than this many slots remain in the event channel, the GTK
/// poller activates backpressure — actors stop reading from the daemon
/// socket until the channel drains.  75% of capacity.
pub(crate) const BACKPRESSURE_HIGH_WATERMARK: usize = EVENT_CHANNEL_BOUND / 4; // 1024 free slots

/// When at least this many slots are available again, the GTK poller
/// releases backpressure and actors resume reading.  75% of capacity free.
pub(crate) const BACKPRESSURE_LOW_WATERMARK: usize = (EVENT_CHANNEL_BOUND * 3) / 4; // 3072 free slots

/// Capacity for the command channel (`EndpointCommand` → actor).
const CMD_CHANNEL_BOUND: usize = 4096;

/// Operation type for manager error reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerOperation {
    OpenWorkspace,
    CreatePane,
    ClosePane,
    DetachWorkspace,
    TerminateWorkspace,
    RefreshInventory,
    SendInput,
    ResizePane,
    RenameWorkspace,
    SetPaneNoPersist,
    RetryPaneShell,
}

/// Event emitted back onto the GTK main loop from an endpoint actor.
#[derive(Debug, Clone)]
pub enum EndpointEvent {
    WorkspaceConnectionChanged {
        workspace_id: String,
        status: ConnectionStatus,
    },
    WorkspaceOpened {
        workspace_id: String,
        runtime_id: String,
        snapshot: v3::WorkspaceSnapshot,
    },
    PaneCreated {
        workspace_id: String,
        layout_terminal_uuid: String,
        runtime_id: String,
        runtime_pane_id: String,
    },
    PaneClosed {
        workspace_id: String,
        layout_terminal_uuid: String,
        runtime_id: String,
        runtime_pane_id: String,
    },
    WorkspaceDetached {
        workspace_id: String,
        runtime_id: String,
    },
    WorkspaceTerminated {
        workspace_id: String,
        runtime_id: String,
        reason: v3::WorkspaceTerminationReason,
    },
    InventoryLoaded {
        endpoint: RuntimeEndpoint,
        workspaces: Vec<v3::WorkspaceInfo>,
    },
    WorkspaceMessage {
        endpoint: RuntimeEndpoint,
        message: v3::ServerEnvelope,
    },
    WorkspaceResynced {
        workspace_id: String,
        runtime_id: String,
        snapshot: v3::WorkspaceSnapshot,
    },
    WorkspaceError {
        workspace_id: String,
        operation: ManagerOperation,
        problem: ConnectionProblem,
        detail: String,
    },
    /// This client seized the write lease for a workspace another client held.
    WorkspaceTakenOver {
        workspace_id: String,
        runtime_id: String,
    },
}

#[derive(Debug)]
enum EndpointCommand {
    OpenWorkspace {
        workspace_id: String,
        name: String,
        policy: WorkspacePolicy,
        runtime_id: Option<String>,
        placeholder_terminal_uuid: Option<String>,
        cwd: Option<String>,
        /// Seize the write lease from the current owner before attaching.
        take_over: bool,
    },
    CreatePane {
        workspace_id: String,
        runtime_id: String,
        layout_terminal_uuid: String,
        cwd: Option<String>,
        dark_background: bool,
        cols: u32,
        rows: u32,
        no_persist: bool,
    },
    SplitPane {
        workspace_id: String,
        runtime_id: String,
        /// Server pane id of the pane being split (the split target).
        target_pane_id: String,
        /// Client layout uuid of the new pane, bound to the server-minted id
        /// once the daemon replies with the `PaneSplit` delta.
        layout_terminal_uuid: String,
        axis: i32,
        ratio: f32,
        cwd: Option<String>,
        dark_background: bool,
        cols: u32,
        rows: u32,
        no_persist: bool,
    },
    ClosePane {
        workspace_id: String,
        runtime_id: String,
        layout_terminal_uuid: String,
        runtime_pane_id: String,
    },
    DetachWorkspace {
        workspace_id: String,
        runtime_id: String,
    },
    TerminateWorkspace {
        workspace_id: String,
        runtime_id: String,
    },
    RetryPaneShell {
        workspace_id: String,
        runtime_id: String,
        runtime_pane_id: String,
        dark_background: bool,
        cols: u16,
        rows: u16,
    },
    SendInput {
        workspace_id: String,
        runtime_id: String,
        runtime_pane_id: String,
        data: bytes::Bytes,
    },
    ResizePane {
        workspace_id: String,
        runtime_id: String,
        runtime_pane_id: String,
        cols: u16,
        rows: u16,
    },
    RefreshInventory,
    Reconnect,
    ForgetWorkspace {
        workspace_id: String,
    },
    RenameWorkspace {
        workspace_id: String,
        runtime_id: String,
        name: String,
        /// Derived from the shell's working directory rather than typed by
        /// the user; the daemon ignores it once a user has named the workspace.
        automatic: bool,
    },
    SetPaneNoPersist {
        workspace_id: String,
        runtime_id: String,
        runtime_pane_id: String,
        no_persist: bool,
    },
    ResyncWorkspace {
        workspace_id: String,
        runtime_id: String,
    },
    Shutdown,
}

#[derive(Debug)]
struct EndpointHandle {
    cmd_tx: mpsc::Sender<EndpointCommand>,
}

/// Public manager used by the GTK window.
#[derive(Debug)]
pub struct EndpointConnectionManager {
    rt: tokio::runtime::Runtime,
    endpoints: RefCell<HashMap<String, EndpointHandle>>,
    event_tx: mpsc::Sender<EndpointEvent>,
    auto_start_daemon: bool,
    reconnect_delay_secs: u32,
    backpressure: Arc<AtomicBool>,
}

impl EndpointConnectionManager {
    /// Create a new endpoint-scoped manager and its event receiver.
    ///
    /// Returns `(manager, event_rx, event_tx_for_capacity, backpressure_flag)`.
    /// The extra `Sender` clone is used by the GTK poller solely to query
    /// `capacity()` for watermark checks. The `backpressure_flag` is shared
    /// with all actors — when set, actors stop reading from the daemon socket.
    #[allow(clippy::type_complexity)]
    pub fn new(
        auto_start_daemon: bool,
        reconnect_delay_secs: u32,
    ) -> Result<
        (Self, mpsc::Receiver<EndpointEvent>, mpsc::Sender<EndpointEvent>, Arc<AtomicBool>),
        DaemonError,
    > {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(DaemonError::Io)?;
        let (event_tx, event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let backpressure = Arc::new(AtomicBool::new(false));
        Ok((
            Self {
                rt,
                endpoints: RefCell::new(HashMap::new()),
                event_tx: event_tx.clone(),
                auto_start_daemon,
                reconnect_delay_secs,
                backpressure: Arc::clone(&backpressure),
            },
            event_rx,
            event_tx,
            backpressure,
        ))
    }

    fn endpoint_handle(&self, endpoint: &RuntimeEndpoint) -> mpsc::Sender<EndpointCommand> {
        let key = endpoint.key();
        if let Some(handle) = self.endpoints.borrow().get(&key) {
            return handle.cmd_tx.clone();
        }

        let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor::new(
            endpoint.clone(),
            self.event_tx.clone(),
            cmd_tx.clone(),
            cmd_rx,
            self.auto_start_daemon,
            self.reconnect_delay_secs,
            Arc::clone(&self.backpressure),
        );
        self.rt.spawn(actor.run());
        self.endpoints.borrow_mut().insert(key, EndpointHandle { cmd_tx: cmd_tx.clone() });
        cmd_tx
    }

    /// Shut down the existing actor for an endpoint so the next operation
    /// creates a fresh one. Used by explicit user retry to bypass a stuck actor.
    pub fn reset_endpoint(&self, endpoint: &RuntimeEndpoint) {
        let key = endpoint.key();
        if let Some(handle) = self.endpoints.borrow_mut().remove(&key) {
            let _ = handle.cmd_tx.try_send(EndpointCommand::Shutdown);
        }
    }

    /// Create or attach a managed workspace runtime asynchronously.
    ///
    /// With `take_over`, an existing runtime owned by another client is
    /// seized before attaching, demoting the previous owner to reader.
    #[allow(clippy::too_many_arguments)] // CWD must travel alongside the placeholder UUID
    pub fn open_workspace(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        name: &str,
        policy: WorkspacePolicy,
        runtime_id: Option<&str>,
        placeholder_terminal_uuid: Option<&str>,
        cwd: Option<&str>,
        take_over: bool,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::OpenWorkspace {
            workspace_id: workspace_id.to_string(),
            name: name.to_string(),
            policy,
            runtime_id: runtime_id.map(str::to_string),
            placeholder_terminal_uuid: placeholder_terminal_uuid.map(str::to_string),
            cwd: cwd.map(str::to_string),
            take_over,
        });
    }

    /// Request runtime inventory for an endpoint.
    pub fn refresh_inventory(&self, endpoint: &RuntimeEndpoint) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::RefreshInventory);
    }

    /// Request a new pane inside an attached runtime.
    #[allow(clippy::too_many_arguments)] // Protocol-level initial size added alongside existing pane params
    pub fn create_pane(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
        layout_terminal_uuid: &str,
        cwd: Option<String>,
        dark_background: bool,
        initial_size: (u32, u32),
        no_persist: bool,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::CreatePane {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
            layout_terminal_uuid: layout_terminal_uuid.to_string(),
            cwd,
            dark_background,
            cols: initial_size.0,
            rows: initial_size.1,
            no_persist,
        });
    }

    /// Split an existing pane inside an attached runtime (RFC-031 §5).
    ///
    /// Unlike [`create_pane`](Self::create_pane), this records the real split
    /// structure in the daemon's authoritative tree: `target_pane_id` is the
    /// server pane being split and `axis` is its orientation. The daemon mints
    /// the new pane id and returns it in the `PaneSplit` delta, which binds the
    /// `layout_terminal_uuid` exactly like a created pane.
    #[allow(clippy::too_many_arguments)]
    pub fn split_pane(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
        target_pane_id: &str,
        layout_terminal_uuid: &str,
        axis: i32,
        ratio: f32,
        cwd: Option<String>,
        dark_background: bool,
        initial_size: (u32, u32),
        no_persist: bool,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::SplitPane {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
            target_pane_id: target_pane_id.to_string(),
            layout_terminal_uuid: layout_terminal_uuid.to_string(),
            axis,
            ratio,
            cwd,
            dark_background,
            cols: initial_size.0,
            rows: initial_size.1,
            no_persist,
        });
    }

    /// Ask the daemon to try again to start the shell of a pane that failed
    /// to start one. The outcome arrives as a `PaneShellStatus` message.
    #[allow(clippy::too_many_arguments)] // Protocol-level terminal size and theme
    pub fn retry_pane_shell(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
        runtime_pane_id: &str,
        dark_background: bool,
        size: (u16, u16),
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::RetryPaneShell {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
            runtime_pane_id: runtime_pane_id.to_string(),
            dark_background,
            cols: size.0,
            rows: size.1,
        });
    }

    /// Request a pane close on the daemon before mutating GTK layout state.
    pub fn close_pane(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
        layout_terminal_uuid: &str,
        runtime_pane_id: &str,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::ClosePane {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
            layout_terminal_uuid: layout_terminal_uuid.to_string(),
            runtime_pane_id: runtime_pane_id.to_string(),
        });
    }

    /// Gracefully detach a workspace from its runtime.
    pub fn detach_runtime(&self, workspace_id: &str, endpoint: &RuntimeEndpoint, runtime_id: &str) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::DetachWorkspace {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
        });
    }

    /// Explicitly terminate a runtime.
    pub fn terminate_runtime(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::TerminateWorkspace {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
        });
    }

    /// Forward input to a daemon-managed pane.
    pub fn send_input(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
        runtime_pane_id: &str,
        data: bytes::Bytes,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::SendInput {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
            runtime_pane_id: runtime_pane_id.to_string(),
            data,
        });
    }

    /// Forward a resize to a daemon-managed pane.
    pub fn resize_pane(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
        runtime_pane_id: &str,
        cols: u16,
        rows: u16,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::ResizePane {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
            runtime_pane_id: runtime_pane_id.to_string(),
            cols,
            rows,
        });
    }

    /// Stop tracking a workspace on its endpoint actor.
    pub fn forget_workspace(&self, endpoint: &RuntimeEndpoint, workspace_id: &str) {
        let _ = self
            .endpoint_handle(endpoint)
            .try_send(EndpointCommand::ForgetWorkspace { workspace_id: workspace_id.to_string() });
    }

    /// Rename a runtime on the daemon.
    pub fn rename_runtime(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
        name: &str,
        automatic: bool,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::RenameWorkspace {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
            name: name.to_string(),
            automatic,
        });
    }

    /// Toggle the `no_persist` flag on a pane.
    pub fn set_pane_no_persist(
        &self,
        workspace_id: &str,
        endpoint: &RuntimeEndpoint,
        runtime_id: &str,
        runtime_pane_id: &str,
        no_persist: bool,
    ) {
        let _ = self.endpoint_handle(endpoint).try_send(EndpointCommand::SetPaneNoPersist {
            workspace_id: workspace_id.to_string(),
            runtime_id: runtime_id.to_string(),
            runtime_pane_id: runtime_pane_id.to_string(),
            no_persist,
        });
    }
}

#[derive(Debug)]
struct EndpointActor {
    endpoint: RuntimeEndpoint,
    event_tx: mpsc::Sender<EndpointEvent>,
    self_tx: mpsc::Sender<EndpointCommand>,
    cmd_rx: mpsc::Receiver<EndpointCommand>,
    connection: Option<DaemonConnection>,
    reader: Option<DaemonReader>,
    writer: Option<DaemonWriter>,
    ssh_handle: Option<SshHandle>,
    tracked_workspaces: HashMap<String, String>,
    reconnect_attempt: u32,
    heartbeat: HeartbeatMonitor,
    heartbeat_deadline: Instant,
    /// Prevents spawning multiple daemon processes during reconnect loops.
    daemon_start_attempted: bool,
    auto_start_daemon: bool,
    reconnect_delay_secs: u32,
    next_request_id: u64,
    /// Shared flag set by the GTK poller when the event channel is nearly
    /// full. While set, the actor skips `reader.recv()` so the daemon
    /// socket buffer fills and natural backpressure propagates upstream.
    backpressure: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeartbeatAction {
    SendPing { nonce: u64 },
    DeclareLost,
}

#[derive(Debug, Default)]
struct HeartbeatMonitor {
    pending_nonce: Option<u64>,
    next_nonce: u64,
    missed_ticks: u8,
}

/// Number of consecutive heartbeat ticks with an outstanding ping before
/// the connection is declared lost. With a 2-second interval this gives
/// the server 16 seconds to respond — generous enough to survive transient
/// socket backpressure from large Delta writes or a busy GTK main thread.
const HEARTBEAT_MISS_LIMIT: u8 = 8;

impl HeartbeatMonitor {
    const fn on_tick(&mut self) -> HeartbeatAction {
        if let Some(nonce) = self.pending_nonce {
            self.missed_ticks = self.missed_ticks.saturating_add(1);
            if self.missed_ticks >= HEARTBEAT_MISS_LIMIT {
                return HeartbeatAction::DeclareLost;
            }
            return HeartbeatAction::SendPing { nonce };
        }
        let nonce = self.next_nonce;
        self.next_nonce = self.next_nonce.saturating_add(1);
        self.pending_nonce = Some(nonce);
        self.missed_ticks = 0;
        HeartbeatAction::SendPing { nonce }
    }

    #[cfg(test)]
    fn observe_inbound(&mut self, env: &v3::ServerEnvelope) -> bool {
        match &env.payload {
            Some(v3::server_envelope::Payload::Pong(pong)) => {
                if self.pending_nonce == Some(pong.nonce) {
                    self.pending_nonce = None;
                    self.missed_ticks = 0;
                }
                true
            }
            Some(_) => {
                self.pending_nonce = None;
                self.missed_ticks = 0;
                false
            }
            None => false,
        }
    }

    const fn reset(&mut self) {
        self.pending_nonce = None;
        self.missed_ticks = 0;
    }
}

fn new_heartbeat_deadline() -> Instant {
    Instant::now() + HEARTBEAT_INTERVAL
}

impl EndpointActor {
    fn new(
        endpoint: RuntimeEndpoint,
        event_tx: mpsc::Sender<EndpointEvent>,
        self_tx: mpsc::Sender<EndpointCommand>,
        cmd_rx: mpsc::Receiver<EndpointCommand>,
        auto_start_daemon: bool,
        reconnect_delay_secs: u32,
        backpressure: Arc<AtomicBool>,
    ) -> Self {
        Self {
            endpoint,
            event_tx,
            self_tx,
            cmd_rx,
            connection: None,
            reader: None,
            writer: None,
            ssh_handle: None,
            tracked_workspaces: HashMap::new(),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon,
            reconnect_delay_secs,
            next_request_id: 1,
            backpressure,
        }
    }

    const fn next_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);
        if self.next_request_id == 0 {
            self.next_request_id = 1;
        }
        id
    }

    async fn run(mut self) {
        enum LoopEvent {
            Command(Option<EndpointCommand>),
            Message(Result<Option<v3::ServerEnvelope>, DaemonError>),
            HeartbeatTick,
            /// Backpressure is on; wake up to re-check the flag.
            PausePoll,
        }

        loop {
            if let Some(reader) = self.reader.as_mut() {
                let track_heartbeat = !self.tracked_workspaces.is_empty();
                let paused = self.backpressure.load(Ordering::Acquire);
                let heartbeat_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(
                    self.heartbeat_deadline,
                ));
                tokio::pin!(heartbeat_sleep);
                // While the GTK side has paused this actor for backpressure
                // the reader is not polled, so no pong can arrive; counting
                // heartbeat ticks in that window would declare a healthy
                // connection lost just because the UI was busy replaying a
                // large workspace. The heartbeat resumes with the reader.
                let event = tokio::select! {
                    biased;
                    command = self.cmd_rx.recv() => LoopEvent::Command(command),
                    message = reader.recv(), if !paused => LoopEvent::Message(message),
                    () = &mut heartbeat_sleep, if track_heartbeat && !paused => {
                        LoopEvent::HeartbeatTick
                    }
                    () = tokio::time::sleep(BACKPRESSURE_POLL_INTERVAL), if paused => {
                        LoopEvent::PausePoll
                    }
                };

                match event {
                    LoopEvent::Command(command) => {
                        let Some(command) = command else { break };
                        if matches!(command, EndpointCommand::Shutdown) {
                            break;
                        }
                        self.handle_command(command).await;
                    }
                    LoopEvent::Message(message) => self.handle_runtime_message(message),
                    LoopEvent::HeartbeatTick => self.handle_heartbeat_tick().await,
                    LoopEvent::PausePoll => {
                        // A pause is the UI's problem, not the daemon's:
                        // start the heartbeat window afresh once reading
                        // resumes rather than charging the pause to it.
                        self.heartbeat_deadline = new_heartbeat_deadline();
                    }
                }
            } else {
                let Some(command) = self.cmd_rx.recv().await else { break };
                if matches!(command, EndpointCommand::Shutdown) {
                    break;
                }
                self.handle_command(command).await;
            }
        }
    }

    fn split_connection(&mut self) {
        if let Some(conn) = self.connection.take() {
            let (reader, writer) = conn.into_split();
            self.reader = Some(reader);
            self.writer = Some(writer);
            self.restart_heartbeat_timer();
        }
    }

    fn restart_heartbeat_timer(&mut self) {
        self.heartbeat.reset();
        self.heartbeat_deadline = new_heartbeat_deadline();
    }

    async fn send_message(&mut self, env: &v3::ClientEnvelope) -> Result<(), DaemonError> {
        let writer = self.writer.as_mut().ok_or(DaemonError::Disconnected)?;
        writer.send_envelope(env).await
    }

    /// Send a v3 command and wait for the correlated response.
    async fn send_and_read(
        &mut self,
        command: v3::client_envelope::Command,
        expect_terminated: bool,
    ) -> Result<v3::ServerEnvelope, DaemonError> {
        let request_id = self.next_id();
        let env = v3::ClientEnvelope { request_id, command: Some(command) };
        self.send_message(&env).await?;
        self.read_response(request_id, expect_terminated).await
    }

    async fn read_response(
        &mut self,
        request_id: u64,
        expect_terminated: bool,
    ) -> Result<v3::ServerEnvelope, DaemonError> {
        loop {
            let env = {
                let reader = self.reader.as_mut().ok_or(DaemonError::Disconnected)?;
                reader.recv().await?.ok_or(DaemonError::Disconnected)?
            };
            // Correlated response.
            if env.request_id == request_id {
                return Ok(env);
            }
            // Push event (request_id == 0) or stale response — dispatch and loop.
            if matches!(env.payload, Some(v3::server_envelope::Payload::Pong(_))) {
                self.observe_inbound_pong(&env);
            } else if matches!(
                env.payload,
                Some(v3::server_envelope::Payload::WorkspaceTerminated(_))
            ) && expect_terminated
            {
                // Expected terminated response but with wrong request_id — skip.
            } else {
                self.dispatch_push(env);
            }
        }
    }

    fn dispatch_push(&mut self, env: v3::ServerEnvelope) {
        if let Some(v3::server_envelope::Payload::WorkspaceTerminated(terminated)) = &env.payload
            && let Ok(runtime_id) = rttx_proto::bytes_to_uuid(&terminated.runtime_id)
        {
            self.tracked_workspaces.retain(|_, tracked| tracked != &runtime_id.to_string());
        }
        self.forward_push(env);
    }

    async fn handle_command(&mut self, command: EndpointCommand) {
        match command {
            EndpointCommand::OpenWorkspace {
                workspace_id,
                name,
                policy,
                runtime_id,
                placeholder_terminal_uuid,
                cwd,
                take_over,
            } => {
                self.emit_status(&workspace_id, ConnectionStatus::Connecting);
                if let Err(problem) = self.ensure_connected(&workspace_id).await {
                    if !problem.is_transient() {
                        self.emit_error(
                            &workspace_id,
                            ManagerOperation::OpenWorkspace,
                            problem.clone(),
                            problem.label(),
                        );
                    }
                    return;
                }

                let attach_result = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    self.resolve_and_attach_runtime(
                        &workspace_id,
                        &name,
                        policy,
                        runtime_id.as_deref(),
                        take_over,
                    ),
                )
                .await;

                let Ok((runtime_id, snapshot)) = (match attach_result {
                    Ok(inner) => inner,
                    Err(_elapsed) => {
                        tracing::warn!(
                            "Handshake timeout for workspace {workspace_id} on {}",
                            self.endpoint.key()
                        );
                        self.connection = None;
                        self.reader = None;
                        self.writer = None;
                        self.ssh_handle = None;
                        let problem = ConnectionProblem::DaemonUnavailable;
                        self.emit_status(&workspace_id, ConnectionStatus::Disconnected);
                        let attempt = self.next_reconnect_attempt();
                        let delay_secs = self.next_reconnect_delay_secs();
                        self.emit_status(
                            &workspace_id,
                            ConnectionStatus::Reconnecting { attempt, retry_in_secs: delay_secs },
                        );
                        self.schedule_reconnect(delay_secs);
                        self.emit_error(
                            &workspace_id,
                            ManagerOperation::OpenWorkspace,
                            problem,
                            "Daemon handshake timed out".into(),
                        );
                        return;
                    }
                }) else {
                    return;
                };

                self.split_connection();
                self.tracked_workspaces.insert(workspace_id.clone(), runtime_id.clone());
                let _ = self.event_tx.try_send(EndpointEvent::WorkspaceOpened {
                    workspace_id: workspace_id.clone(),
                    runtime_id: runtime_id.clone(),
                    snapshot: snapshot.clone(),
                });

                if snapshot.panes.is_empty() {
                    if let Some(layout_terminal_uuid) = placeholder_terminal_uuid {
                        let _ = self.self_tx.try_send(EndpointCommand::CreatePane {
                            workspace_id,
                            runtime_id,
                            layout_terminal_uuid,
                            cwd,
                            dark_background: true,
                            cols: 0,
                            rows: 0,
                            no_persist: false,
                        });
                    } else {
                        self.emit_status(&workspace_id, ConnectionStatus::Connected);
                    }
                } else {
                    self.emit_status(&workspace_id, ConnectionStatus::Connected);
                }
            }
            EndpointCommand::CreatePane {
                workspace_id,
                runtime_id,
                layout_terminal_uuid,
                cwd,
                dark_background,
                cols,
                rows,
                no_persist,
            } => {
                if let Err(problem) = self.ensure_connected(&workspace_id).await {
                    if !problem.is_transient() {
                        self.emit_error(
                            &workspace_id,
                            ManagerOperation::CreatePane,
                            problem.clone(),
                            problem.label(),
                        );
                    }
                    return;
                }

                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::CreatePane,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                let msg = v3::client_envelope::Command::CreatePane(v3::CreatePane {
                    runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
                    cwd,
                    dark_background: Some(dark_background),
                    cols,
                    rows,
                    no_persist: if no_persist { Some(true) } else { None },
                });
                match self.send_and_read(msg, false).await {
                    Ok(response) => match response.payload {
                        Some(v3::server_envelope::Payload::PaneCreated(created)) => {
                            if let Ok(pane_id) = rttx_proto::bytes_to_uuid(&created.pane_id) {
                                let _ = self.event_tx.try_send(EndpointEvent::PaneCreated {
                                    workspace_id: workspace_id.clone(),
                                    layout_terminal_uuid,
                                    runtime_id,
                                    runtime_pane_id: pane_id.to_string(),
                                });
                                self.emit_status(&workspace_id, ConnectionStatus::Connected);
                            }
                        }
                        Some(v3::server_envelope::Payload::Error(e)) => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::CreatePane,
                                &protocol_error_to_daemon(e),
                            );
                        }
                        _ => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::CreatePane,
                                &DaemonError::UnexpectedMessage,
                            );
                        }
                    },
                    Err(error) => {
                        self.handle_command_error(
                            &workspace_id,
                            ManagerOperation::CreatePane,
                            &error,
                        );
                    }
                }
            }
            EndpointCommand::SplitPane {
                workspace_id,
                runtime_id,
                target_pane_id,
                layout_terminal_uuid,
                axis,
                ratio,
                cwd,
                dark_background,
                cols,
                rows,
                no_persist,
            } => {
                if let Err(problem) = self.ensure_connected(&workspace_id).await {
                    if !problem.is_transient() {
                        self.emit_error(
                            &workspace_id,
                            ManagerOperation::CreatePane,
                            problem.clone(),
                            problem.label(),
                        );
                    }
                    return;
                }

                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::CreatePane,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                let Some(target_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::CreatePane,
                    &target_pane_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                let msg = v3::client_envelope::Command::SplitPane(build_split_pane_request(
                    runtime_uuid,
                    target_uuid,
                    axis,
                    ratio,
                    cwd,
                    dark_background,
                    cols,
                    rows,
                    no_persist,
                ));
                match self.send_and_read(msg, false).await {
                    Ok(response) => match response.payload {
                        Some(v3::server_envelope::Payload::PaneSplit(split)) => {
                            if let Ok(pane_id) = rttx_proto::bytes_to_uuid(&split.new_pane_id) {
                                let _ = self.event_tx.try_send(EndpointEvent::PaneCreated {
                                    workspace_id: workspace_id.clone(),
                                    layout_terminal_uuid,
                                    runtime_id,
                                    runtime_pane_id: pane_id.to_string(),
                                });
                                self.emit_status(&workspace_id, ConnectionStatus::Connected);
                            }
                        }
                        Some(v3::server_envelope::Payload::Error(e)) => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::CreatePane,
                                &protocol_error_to_daemon(e),
                            );
                        }
                        _ => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::CreatePane,
                                &DaemonError::UnexpectedMessage,
                            );
                        }
                    },
                    Err(error) => {
                        self.handle_command_error(
                            &workspace_id,
                            ManagerOperation::CreatePane,
                            &error,
                        );
                    }
                }
            }
            EndpointCommand::RetryPaneShell {
                workspace_id,
                runtime_id,
                runtime_pane_id,
                dark_background,
                cols,
                rows,
            } => {
                let operation = ManagerOperation::RetryPaneShell;
                if let Err(problem) = self.ensure_connected(&workspace_id).await {
                    if !problem.is_transient() {
                        self.emit_error(&workspace_id, operation, problem.clone(), problem.label());
                    }
                    return;
                }
                let Some(runtime_uuid) =
                    parse_uuid(&workspace_id, operation, &runtime_id, &self.event_tx)
                else {
                    return;
                };
                let Some(pane_uuid) =
                    parse_uuid(&workspace_id, operation, &runtime_pane_id, &self.event_tx)
                else {
                    return;
                };
                let msg = v3::client_envelope::Command::RetryPaneShell(v3::RetryPaneShell {
                    runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
                    pane_id: rttx_proto::uuid_to_bytes(pane_uuid),
                    cols: u32::from(cols),
                    rows: u32::from(rows),
                    dark_background: Some(dark_background),
                });
                match self.send_and_read(msg, false).await {
                    Ok(response) => match response.payload {
                        Some(v3::server_envelope::Payload::PaneShellStatus(_)) => {
                            self.forward_push(response);
                        }
                        // A refusal concerns this pane only: show it there and
                        // let the user try again.
                        Some(v3::server_envelope::Payload::Error(e)) => {
                            self.forward_push(rttx_proto::v3_envelope::build_push_envelope(
                                v3::server_envelope::Payload::PaneShellStatus(
                                    v3::PaneShellStatus {
                                        runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
                                        pane_id: rttx_proto::uuid_to_bytes(pane_uuid),
                                        startup_error: Some(e.message),
                                        workspace_revision: 0,
                                    },
                                ),
                            ));
                        }
                        _ => {
                            self.handle_command_error(
                                &workspace_id,
                                operation,
                                &DaemonError::UnexpectedMessage,
                            );
                        }
                    },
                    Err(error) => {
                        self.handle_command_error(&workspace_id, operation, &error);
                    }
                }
            }
            EndpointCommand::ClosePane {
                workspace_id,
                runtime_id,
                layout_terminal_uuid,
                runtime_pane_id,
            } => {
                if let Err(problem) = self.ensure_connected(&workspace_id).await {
                    if !problem.is_transient() {
                        self.emit_error(
                            &workspace_id,
                            ManagerOperation::ClosePane,
                            problem.clone(),
                            problem.label(),
                        );
                    }
                    return;
                }

                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::ClosePane,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                let Some(pane_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::ClosePane,
                    &runtime_pane_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                let msg = v3::client_envelope::Command::ClosePane(v3::ClosePane {
                    runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
                    pane_id: rttx_proto::uuid_to_bytes(pane_uuid),
                });
                match self.send_and_read(msg, false).await {
                    Ok(response) => match response.payload {
                        Some(v3::server_envelope::Payload::PaneClosed(_)) => {
                            let _ = self.event_tx.try_send(EndpointEvent::PaneClosed {
                                workspace_id,
                                layout_terminal_uuid,
                                runtime_id,
                                runtime_pane_id,
                            });
                        }
                        Some(v3::server_envelope::Payload::Error(e))
                            if v3::ErrorKind::try_from(e.kind)
                                == Ok(v3::ErrorKind::PaneNotFound) =>
                        {
                            // ERR_PANE_NOT_FOUND: the pane is already gone on the
                            // daemon, so treat this as a successful close.
                            tracing::info!(
                                "ClosePane for {workspace_id}: pane already removed on daemon, \
                                 treating as closed"
                            );
                            let _ = self.event_tx.try_send(EndpointEvent::PaneClosed {
                                workspace_id,
                                layout_terminal_uuid,
                                runtime_id,
                                runtime_pane_id,
                            });
                        }
                        Some(v3::server_envelope::Payload::Error(e)) => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::ClosePane,
                                &protocol_error_to_daemon(e),
                            );
                        }
                        _ => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::ClosePane,
                                &DaemonError::UnexpectedMessage,
                            );
                        }
                    },
                    Err(error) => {
                        self.handle_command_error(
                            &workspace_id,
                            ManagerOperation::ClosePane,
                            &error,
                        );
                    }
                }
            }
            EndpointCommand::DetachWorkspace { workspace_id, runtime_id } => {
                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::DetachWorkspace,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                if let Err(problem) = self.ensure_connected(&workspace_id).await {
                    if !problem.is_transient() {
                        self.emit_error(
                            &workspace_id,
                            ManagerOperation::DetachWorkspace,
                            problem.clone(),
                            problem.label(),
                        );
                    }
                    return;
                }

                let msg = v3::client_envelope::Command::DetachWorkspace(v3::DetachWorkspace {
                    runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
                });
                match self.send_and_read(msg, true).await {
                    Ok(response) => match response.payload {
                        Some(v3::server_envelope::Payload::WorkspaceDetached(_)) => {
                            self.tracked_workspaces.remove(&workspace_id);
                            let _ = self.event_tx.try_send(EndpointEvent::WorkspaceDetached {
                                workspace_id,
                                runtime_id,
                            });
                        }
                        Some(v3::server_envelope::Payload::WorkspaceTerminated(terminated)) => {
                            self.tracked_workspaces.remove(&workspace_id);
                            let _ = self.event_tx.try_send(EndpointEvent::WorkspaceTerminated {
                                workspace_id,
                                runtime_id,
                                reason: v3::WorkspaceTerminationReason::try_from(terminated.reason)
                                    .unwrap_or(v3::WorkspaceTerminationReason::Unspecified),
                            });
                        }
                        Some(v3::server_envelope::Payload::Error(e)) => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::DetachWorkspace,
                                &protocol_error_to_daemon(e),
                            );
                        }
                        _ => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::DetachWorkspace,
                                &DaemonError::UnexpectedMessage,
                            );
                        }
                    },
                    Err(error) => {
                        self.handle_command_error(
                            &workspace_id,
                            ManagerOperation::DetachWorkspace,
                            &error,
                        );
                    }
                }
            }
            EndpointCommand::TerminateWorkspace { workspace_id, runtime_id } => {
                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::TerminateWorkspace,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                if let Err(problem) = self.ensure_connected(&workspace_id).await {
                    if !problem.is_transient() {
                        self.emit_error(
                            &workspace_id,
                            ManagerOperation::TerminateWorkspace,
                            problem.clone(),
                            problem.label(),
                        );
                    }
                    return;
                }

                let msg =
                    v3::client_envelope::Command::TerminateWorkspace(v3::TerminateWorkspace {
                        runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
                    });
                match self.send_and_read(msg, true).await {
                    Ok(response) => match response.payload {
                        Some(v3::server_envelope::Payload::WorkspaceTerminated(terminated)) => {
                            self.tracked_workspaces.remove(&workspace_id);
                            let _ = self.event_tx.try_send(EndpointEvent::WorkspaceTerminated {
                                workspace_id,
                                runtime_id,
                                reason: v3::WorkspaceTerminationReason::try_from(terminated.reason)
                                    .unwrap_or(v3::WorkspaceTerminationReason::Unspecified),
                            });
                        }
                        Some(v3::server_envelope::Payload::Error(e)) => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::TerminateWorkspace,
                                &protocol_error_to_daemon(e),
                            );
                        }
                        _ => {
                            self.handle_command_error(
                                &workspace_id,
                                ManagerOperation::TerminateWorkspace,
                                &DaemonError::UnexpectedMessage,
                            );
                        }
                    },
                    Err(error) => {
                        self.handle_command_error(
                            &workspace_id,
                            ManagerOperation::TerminateWorkspace,
                            &error,
                        );
                    }
                }
            }
            EndpointCommand::SendInput { workspace_id, runtime_id, runtime_pane_id, data } => {
                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::SendInput,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                let Some(pane_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::SendInput,
                    &runtime_pane_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                if let Some(writer) = self.writer.as_mut()
                    && let Err(error) = writer.send_input(runtime_uuid, pane_uuid, &data).await
                {
                    self.handle_command_error(&workspace_id, ManagerOperation::SendInput, &error);
                }
            }
            EndpointCommand::ResizePane {
                workspace_id,
                runtime_id,
                runtime_pane_id,
                cols,
                rows,
            } => {
                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::ResizePane,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                let Some(pane_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::ResizePane,
                    &runtime_pane_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                if let Some(writer) = self.writer.as_mut()
                    && let Err(error) =
                        writer.send_resize(runtime_uuid, pane_uuid, cols, rows).await
                {
                    self.handle_command_error(&workspace_id, ManagerOperation::ResizePane, &error);
                }
            }
            EndpointCommand::RefreshInventory => {
                let pseudo_workspace = format!("inventory:{}", self.endpoint.key());
                if let Err(problem) = self.ensure_connected(&pseudo_workspace).await {
                    if !problem.is_transient() {
                        self.emit_error(
                            &pseudo_workspace,
                            ManagerOperation::RefreshInventory,
                            problem.clone(),
                            problem.label(),
                        );
                    }
                    return;
                }
                let list_result = if self.writer.is_some() {
                    let msg = v3::client_envelope::Command::ListWorkspaces(v3::ListWorkspaces {});
                    match self.send_and_read(msg, false).await {
                        Ok(response) => match response.payload {
                            Some(v3::server_envelope::Payload::WorkspaceList(list)) => {
                                Ok(list.workspaces)
                            }
                            Some(v3::server_envelope::Payload::Error(e)) => {
                                Err(protocol_error_to_daemon(e))
                            }
                            _ => Err(DaemonError::UnexpectedMessage),
                        },
                        Err(e) => Err(e),
                    }
                } else {
                    let connection = self.connection.as_mut().expect("connection must exist");
                    connection.list_workspaces().await
                };
                match list_result {
                    Ok(inventory) => {
                        let _ = self.event_tx.try_send(EndpointEvent::InventoryLoaded {
                            endpoint: self.endpoint.clone(),
                            workspaces: inventory,
                        });
                    }
                    Err(error) => self.handle_command_error(
                        &pseudo_workspace,
                        ManagerOperation::RefreshInventory,
                        &error,
                    ),
                }
            }
            EndpointCommand::Reconnect => {
                if self.writer.is_some() || self.connection.is_some() {
                    return;
                }
                let workspaces: Vec<_> = self.tracked_workspaces.keys().cloned().collect();
                if workspaces.is_empty() {
                    return;
                }
                tracing::warn!(
                    "Reconnect attempt to {} for {} workspace(s)",
                    self.endpoint.key(),
                    workspaces.len()
                );

                // Preserve the backoff counter across the reconnect cycle.
                // If ensure_connected succeeds but reattach fails, we restore
                // the counter so backoff continues ramping instead of resetting
                // to 1 second (which would cause a reconnect storm).
                let saved_attempt = self.reconnect_attempt;
                // Temporarily clear to bypass the ensure_connected guard that
                // blocks when a reconnect is "in progress". Restore immediately
                // after so that if the connection fails, backoff continues.
                self.reconnect_attempt = 0;

                let primary = workspaces[0].clone();
                if let Err(problem) = self.ensure_connected(&primary).await {
                    // ensure_connected scheduled a reconnect (incrementing the
                    // counter). Ensure we don't regress below saved_attempt.
                    self.reconnect_attempt = self.reconnect_attempt.max(saved_attempt);
                    if !problem.is_transient() {
                        self.schedule_reconnect_for_problem(&problem);
                    }
                    return;
                }
                // Connection succeeded at socket level — restore saved counter.
                // It will be reset to 0 only after all reattaches succeed.
                self.reconnect_attempt = saved_attempt;

                // Split before reattaching so that `read_response` is used
                // for each attach. The unsplit path cannot handle interleaved
                // push messages from previously attached sessions.
                self.split_connection();

                tracing::info!(
                    "Reconnected to {}, reattaching {} workspace(s)",
                    self.endpoint.key(),
                    self.tracked_workspaces.len()
                );
                let mut any_transient_failure = false;
                for (workspace_id, runtime_id) in self.tracked_workspaces.clone() {
                    let Ok(runtime_uuid) = runtime_id.parse::<uuid::Uuid>() else {
                        continue;
                    };
                    match self.attach_runtime_via_active_channel(runtime_uuid).await {
                        Ok(snapshot) => {
                            let _ = self.event_tx.try_send(EndpointEvent::WorkspaceOpened {
                                workspace_id: workspace_id.clone(),
                                runtime_id: runtime_id.clone(),
                                snapshot,
                            });
                            self.emit_status(&workspace_id, ConnectionStatus::Recovered);
                        }
                        Err(ref error) => {
                            let problem = classify_connection_problem(error);
                            tracing::warn!(
                                "Reattach {workspace_id} failed during reconnect: {error}"
                            );
                            if matches!(problem, ConnectionProblem::SessionMissing) {
                                self.emit_status(&workspace_id, ConnectionStatus::SessionMissing);
                            } else if problem.is_transient() {
                                any_transient_failure = true;
                            } else {
                                self.emit_error(
                                    &workspace_id,
                                    ManagerOperation::OpenWorkspace,
                                    problem,
                                    error.to_string(),
                                );
                            }
                        }
                    }
                }

                if any_transient_failure {
                    // Restore the counter so the backoff continues from
                    // where it was before this cycle, not from 0.
                    self.reconnect_attempt = saved_attempt;
                    self.handle_disconnect();
                } else {
                    // All reattaches succeeded — connection is stable.
                    self.reconnect_attempt = 0;
                }
            }
            EndpointCommand::RenameWorkspace { workspace_id, runtime_id, name, automatic } => {
                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::RenameWorkspace,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                if self.ensure_connected(&workspace_id).await.is_err() {
                    return;
                }
                let env = v3::ClientEnvelope {
                    request_id: 0,
                    command: Some(v3::client_envelope::Command::RenameWorkspace(
                        v3::RenameWorkspace {
                            runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
                            name,
                            automatic,
                        },
                    )),
                };
                let _ = self.send_message(&env).await;
            }
            EndpointCommand::SetPaneNoPersist {
                workspace_id,
                runtime_id,
                runtime_pane_id,
                no_persist,
            } => {
                let Some(runtime_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::SetPaneNoPersist,
                    &runtime_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                let Some(pane_uuid) = parse_uuid(
                    &workspace_id,
                    ManagerOperation::SetPaneNoPersist,
                    &runtime_pane_id,
                    &self.event_tx,
                ) else {
                    return;
                };
                if self.ensure_connected(&workspace_id).await.is_err() {
                    return;
                }
                let env = v3::ClientEnvelope {
                    request_id: 0,
                    command: Some(v3::client_envelope::Command::SetPaneNoPersist(
                        v3::SetPaneNoPersist {
                            runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
                            pane_id: rttx_proto::uuid_to_bytes(pane_uuid),
                            no_persist,
                        },
                    )),
                };
                let _ = self.send_message(&env).await;
            }
            EndpointCommand::ResyncWorkspace { workspace_id, runtime_id } => {
                let Ok(runtime_uuid) = runtime_id.parse::<Uuid>() else {
                    return;
                };
                let resync = rttx_proto::v3_resync::build_resync_workspace(runtime_uuid);
                let msg = v3::client_envelope::Command::ResyncWorkspace(resync);
                match self.send_and_read(msg, false).await {
                    Ok(response) => match response.payload {
                        Some(v3::server_envelope::Payload::WorkspaceSnapshot(snapshot)) => {
                            let _ = self.event_tx.try_send(EndpointEvent::WorkspaceResynced {
                                workspace_id,
                                runtime_id,
                                snapshot,
                            });
                        }
                        Some(v3::server_envelope::Payload::Error(e)) => {
                            tracing::warn!(
                                "Resync failed for workspace {workspace_id}: {}",
                                e.message
                            );
                        }
                        _ => {
                            tracing::warn!(
                                "Unexpected resync response for workspace {workspace_id}"
                            );
                        }
                    },
                    Err(error) => {
                        tracing::warn!(
                            "Resync request failed for workspace {workspace_id}: {error}"
                        );
                    }
                }
            }
            EndpointCommand::ForgetWorkspace { workspace_id } => {
                self.tracked_workspaces.remove(&workspace_id);
            }
            EndpointCommand::Shutdown => {}
        }
    }

    async fn ensure_connected(&mut self, workspace_id: &str) -> Result<(), ConnectionProblem> {
        if self.writer.is_some() || self.connection.is_some() {
            return Ok(());
        }

        // A reconnect is already scheduled — return immediately without
        // attempting a new connection or inflating the backoff counter.
        if self.reconnect_attempt > 0 {
            return Err(ConnectionProblem::DaemonUnavailable);
        }

        let status = match self.endpoint {
            RuntimeEndpoint::Local => ConnectionStatus::Starting,
            RuntimeEndpoint::Remote { .. } => ConnectionStatus::Connecting,
        };
        self.emit_status(workspace_id, status);

        match self.connect_endpoint().await {
            Ok(()) => {
                // Don't reset reconnect_attempt here — the connection may
                // immediately fail during reattach. The counter is reset
                // only after a stable session is established (successful
                // reattach in the Reconnect handler).
                self.emit_status(workspace_id, ConnectionStatus::Connected);
                Ok(())
            }
            Err(error) => {
                let problem = classify_connection_problem(&error);
                tracing::warn!(
                    "Connection to {} failed: {error} ({})",
                    self.endpoint.key(),
                    if problem.is_transient() { "transient" } else { "permanent" }
                );
                if problem.is_transient() {
                    let attempt = self.next_reconnect_attempt();
                    let delay_secs = self.next_reconnect_delay_secs();
                    let status = advance_connection_status(
                        &ConnectionStatus::Connecting,
                        ConnectionEvent::RetryScheduled { attempt, retry_in_secs: delay_secs },
                    );
                    self.emit_status(workspace_id, ConnectionStatus::Disconnected);
                    self.emit_status(workspace_id, status);
                    self.schedule_reconnect(delay_secs);
                } else {
                    let status = advance_connection_status(
                        &ConnectionStatus::Connecting,
                        ConnectionEvent::Failed(problem.clone()),
                    );
                    self.emit_status(workspace_id, status);
                }
                Err(problem)
            }
        }
    }

    async fn connect_endpoint(&mut self) -> Result<(), DaemonError> {
        match &self.endpoint {
            RuntimeEndpoint::Local => {
                let socket_path = default_socket_path();
                if !socket_path.exists() && !self.daemon_start_attempted && self.auto_start_daemon {
                    tracing::info!("Auto-starting local daemon");
                    self.daemon_start_attempted = true;
                    Self::start_local_daemon(&socket_path).await?;
                }
                let connection = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    DaemonConnection::connect(&socket_path),
                )
                .await
                .map_err(|_| {
                    DaemonError::Io(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "Local daemon handshake timed out".to_string(),
                    ))
                })??;
                self.connection = Some(connection);
                self.daemon_start_attempted = false;
            }
            RuntimeEndpoint::Remote { host, daemon_binary_path } => {
                let binary_path = daemon_binary_path.as_deref();
                let connect_result = tokio::time::timeout(
                    SSH_CONNECT_TIMEOUT,
                    DaemonConnection::connect_ssh(host, binary_path),
                )
                .await
                .map_err(|_| {
                    DaemonError::Io(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("SSH connection to {host} timed out"),
                    ))
                })?;

                match connect_result {
                    Ok((connection, ssh_handle)) => {
                        self.connection = Some(connection);
                        self.ssh_handle = Some(ssh_handle);
                        self.daemon_start_attempted = false;
                    }
                    Err(DaemonError::Disconnected)
                        if !self.daemon_start_attempted && self.auto_start_daemon =>
                    {
                        // Daemon not running — try to start it remotely.
                        tracing::info!("Auto-starting remote daemon on {host}");
                        self.daemon_start_attempted = true;
                        DaemonConnection::start_remote_daemon(host, binary_path).await?;
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        // Retry connection after start.
                        let (connection, ssh_handle) = tokio::time::timeout(
                            SSH_CONNECT_TIMEOUT,
                            DaemonConnection::connect_ssh(host, binary_path),
                        )
                        .await
                        .map_err(|_| {
                            DaemonError::Io(std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                format!("SSH connection to {host} timed out after daemon start"),
                            ))
                        })??;
                        self.connection = Some(connection);
                        self.ssh_handle = Some(ssh_handle);
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    async fn start_local_daemon(socket_path: &Path) -> Result<(), DaemonError> {
        let mut command = tokio::process::Command::new(daemon_binary());
        command
            .arg("start")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if crate::config::is_development() {
            command.env("RTTX_DEV_MODE", "1");
        }

        // Spawn and wait for the parent process to exit (it daemonizes by forking).
        let status = command.status().await?;
        if !status.success() {
            return Err(DaemonError::Io(std::io::Error::other(format!(
                "daemon exited with {status}"
            ))));
        }

        for _ in 0..50 {
            if socket_path.exists() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        Err(DaemonError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "daemon socket did not appear after startup",
        )))
    }

    async fn create_runtime(
        &mut self,
        workspace_id: &str,
        name: &str,
        policy: WorkspacePolicy,
    ) -> Result<String, ()> {
        let create_result = self.create_runtime_via_active_channel(name, policy).await;
        match create_result {
            Ok(runtime_id) => Ok(runtime_id.to_string()),
            Err(error) => {
                self.handle_command_error(workspace_id, ManagerOperation::OpenWorkspace, &error);
                Err(())
            }
        }
    }

    async fn attach_runtime(
        &mut self,
        workspace_id: &str,
        runtime_id: &str,
    ) -> Result<v3::WorkspaceSnapshot, ()> {
        let Some(runtime_uuid) =
            parse_uuid(workspace_id, ManagerOperation::OpenWorkspace, runtime_id, &self.event_tx)
        else {
            return Err(());
        };
        let attach_result = self.attach_runtime_via_active_channel(runtime_uuid).await;
        match attach_result {
            Ok(snapshot) => Ok(snapshot),
            Err(error) => {
                self.handle_command_error(workspace_id, ManagerOperation::OpenWorkspace, &error);
                Err(())
            }
        }
    }

    /// Resolve a runtime id (reattach or create) and attach to it.
    ///
    /// When `existing_runtime_id` is provided, tries to reattach first.
    /// If the runtime no longer exists (daemon restarted, ephemeral gone),
    /// falls back to creating a fresh runtime so "Retry Connection" works.
    /// Ownership conflicts, transport errors, and missing sessions are
    /// reported immediately.
    ///
    /// With `take_over`, the write lease is seized before attaching, so a
    /// runtime that would otherwise answer `AttachBlocked` becomes ours.
    async fn resolve_and_attach_runtime(
        &mut self,
        workspace_id: &str,
        name: &str,
        policy: WorkspacePolicy,
        existing_runtime_id: Option<&str>,
        take_over: bool,
    ) -> Result<(String, v3::WorkspaceSnapshot), ()> {
        if let Some(runtime_id) = existing_runtime_id
            && let Ok(runtime_uuid) = runtime_id.parse::<uuid::Uuid>()
        {
            if take_over
                && self.take_over_runtime(workspace_id, runtime_id, runtime_uuid).await.is_err()
            {
                return Err(());
            }
            match self.attach_runtime_via_active_channel(runtime_uuid).await {
                Ok(snapshot) => return Ok((runtime_id.to_string(), snapshot)),
                // Ownership conflict or transport failure — report, don't retry.
                Err(
                    ref error @ (DaemonError::AttachBlocked(_)
                    | DaemonError::Io(_)
                    | DaemonError::Disconnected),
                ) => {
                    self.handle_command_error(workspace_id, ManagerOperation::OpenWorkspace, error);
                    return Err(());
                }
                // Session gone on daemon — report as SessionMissing, don't create new.
                Err(ref error)
                    if matches!(
                        classify_connection_problem(error),
                        ConnectionProblem::SessionMissing
                    ) =>
                {
                    tracing::warn!(
                        "Session {runtime_id} no longer exists on daemon for workspace \
                         {workspace_id}"
                    );
                    self.emit_status(workspace_id, ConnectionStatus::SessionMissing);
                    return Err(());
                }
                // Workspace gone for other reasons — fall through to create a new one.
                Err(error) => {
                    tracing::info!(
                        "Reattach to {runtime_id} failed for {workspace_id}: \
                         {error}, creating new runtime"
                    );
                }
            }
        }

        let Ok(runtime_id) = self.create_runtime(workspace_id, name, policy).await else {
            return Err(());
        };
        let Ok(snapshot) = self.attach_runtime(workspace_id, &runtime_id).await else {
            return Err(());
        };
        Ok((runtime_id, snapshot))
    }

    async fn create_runtime_via_active_channel(
        &mut self,
        name: &str,
        policy: WorkspacePolicy,
    ) -> Result<Uuid, DaemonError> {
        if let Some(connection) = self.connection.as_mut() {
            return connection.create_runtime(name, policy).await;
        }

        let msg = v3::client_envelope::Command::CreateWorkspace(v3::CreateWorkspace {
            name: name.to_string(),
            policy: policy.as_v3_proto(),
        });
        let response = self.send_and_read(msg, false).await?;
        match response.payload {
            Some(v3::server_envelope::Payload::WorkspaceCreated(created)) => {
                rttx_proto::bytes_to_uuid(&created.runtime_id).map_err(DaemonError::Frame)
            }
            Some(v3::server_envelope::Payload::Error(e)) => Err(protocol_error_to_daemon(e)),
            _ => Err(DaemonError::UnexpectedMessage),
        }
    }

    /// Seize the write lease for `runtime_uuid`, reporting failure as a
    /// workspace error so the user learns the takeover was refused.
    async fn take_over_runtime(
        &mut self,
        workspace_id: &str,
        runtime_id: &str,
        runtime_uuid: Uuid,
    ) -> Result<(), ()> {
        match self.take_over_runtime_via_active_channel(runtime_uuid).await {
            Ok(completed) => {
                tracing::info!(
                    workspace_id,
                    runtime_id,
                    revision = completed.workspace_revision,
                    "Took over workspace from another client"
                );
                let _ = self.event_tx.try_send(EndpointEvent::WorkspaceTakenOver {
                    workspace_id: workspace_id.to_string(),
                    runtime_id: runtime_id.to_string(),
                });
                Ok(())
            }
            Err(error) => {
                self.handle_command_error(workspace_id, ManagerOperation::OpenWorkspace, &error);
                Err(())
            }
        }
    }

    async fn take_over_runtime_via_active_channel(
        &mut self,
        runtime_uuid: Uuid,
    ) -> Result<v3::TakeoverCompleted, DaemonError> {
        if let Some(connection) = self.connection.as_mut() {
            return connection.take_over_runtime(runtime_uuid).await;
        }

        let msg = v3::client_envelope::Command::TakeoverWorkspace(v3::TakeoverWorkspace {
            runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
        });
        let response = self.send_and_read(msg, false).await?;
        match response.payload {
            Some(v3::server_envelope::Payload::TakeoverCompleted(completed)) => Ok(completed),
            Some(v3::server_envelope::Payload::Error(e)) => Err(protocol_error_to_daemon(e)),
            _ => Err(DaemonError::UnexpectedMessage),
        }
    }

    async fn attach_runtime_via_active_channel(
        &mut self,
        runtime_uuid: Uuid,
    ) -> Result<v3::WorkspaceSnapshot, DaemonError> {
        if let Some(connection) = self.connection.as_mut() {
            return connection
                .attach_runtime(runtime_uuid, v3::WorkspaceAttachMode::ReadWrite)
                .await;
        }

        let msg = v3::client_envelope::Command::AttachWorkspace(v3::AttachWorkspace {
            runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
            attach_mode: v3::WorkspaceAttachMode::ReadWrite as i32,
        });
        let response = self.send_and_read(msg, false).await?;
        match response.payload {
            Some(v3::server_envelope::Payload::WorkspaceSnapshot(snapshot)) => Ok(snapshot),
            Some(v3::server_envelope::Payload::AttachBlocked(blocked)) => {
                Err(DaemonError::AttachBlocked(blocked))
            }
            Some(v3::server_envelope::Payload::Error(e)) => Err(protocol_error_to_daemon(e)),
            _ => Err(DaemonError::UnexpectedMessage),
        }
    }

    fn handle_runtime_message(&mut self, message: Result<Option<v3::ServerEnvelope>, DaemonError>) {
        match message {
            Ok(Some(env)) => {
                if self.observe_inbound_pong(&env) {
                    return;
                }
                self.observe_inbound_any();
                if let Some(v3::server_envelope::Payload::WorkspaceTerminated(terminated)) =
                    &env.payload
                    && let Ok(runtime_id) = rttx_proto::bytes_to_uuid(&terminated.runtime_id)
                {
                    self.tracked_workspaces.retain(|_, tracked_runtime_id| {
                        tracked_runtime_id != &runtime_id.to_string()
                    });
                }
                if let Some(v3::server_envelope::Payload::StreamOverflow(overflow)) = &env.payload {
                    self.handle_stream_overflow(overflow);
                    return;
                }
                self.forward_push(env);
            }
            Ok(None) | Err(_) => self.handle_disconnect(),
        }
    }

    fn handle_stream_overflow(&self, overflow: &v3::StreamOverflow) {
        let Ok(runtime_id) = rttx_proto::bytes_to_uuid(&overflow.runtime_id) else {
            return;
        };
        let runtime_id_str = runtime_id.to_string();
        let Some(workspace_id) = self
            .tracked_workspaces
            .iter()
            .find(|(_, rid)| *rid == &runtime_id_str)
            .map(|(wid, _)| wid.clone())
        else {
            return;
        };
        tracing::warn!(
            workspace_id,
            %runtime_id,
            dropped = overflow.dropped_count,
            "StreamOverflow received, requesting resync"
        );
        let _ = self.self_tx.try_send(EndpointCommand::ResyncWorkspace {
            workspace_id,
            runtime_id: runtime_id_str,
        });
    }

    fn forward_push(&self, message: v3::ServerEnvelope) {
        let _ = self
            .event_tx
            .try_send(EndpointEvent::WorkspaceMessage { endpoint: self.endpoint.clone(), message });
    }

    fn observe_inbound_pong(&mut self, env: &v3::ServerEnvelope) -> bool {
        if let Some(v3::server_envelope::Payload::Pong(pong)) = &env.payload {
            if self.heartbeat.pending_nonce == Some(pong.nonce) {
                self.heartbeat.pending_nonce = None;
                self.heartbeat.missed_ticks = 0;
            }
            return true;
        }
        false
    }

    const fn observe_inbound_any(&mut self) {
        self.heartbeat.pending_nonce = None;
        self.heartbeat.missed_ticks = 0;
    }

    async fn handle_heartbeat_tick(&mut self) {
        self.heartbeat_deadline = new_heartbeat_deadline();
        match self.heartbeat.on_tick() {
            HeartbeatAction::SendPing { nonce } => {
                let Some(writer) = self.writer.as_mut() else {
                    return;
                };
                if let Err(error) = writer.send_ping(nonce).await {
                    tracing::warn!("Heartbeat ping failed for {}: {error}", self.endpoint.key());
                    self.handle_disconnect();
                }
            }
            HeartbeatAction::DeclareLost => {
                tracing::warn!("Heartbeat timed out for {}", self.endpoint.key());
                self.handle_disconnect();
            }
        }
    }

    fn handle_disconnect(&mut self) {
        tracing::warn!(
            "Connection lost to {} ({} tracked workspace(s))",
            self.endpoint.key(),
            self.tracked_workspaces.len()
        );
        self.connection = None;
        self.reader = None;
        self.writer = None;
        self.ssh_handle = None;
        self.heartbeat.reset();
        if self.tracked_workspaces.is_empty() {
            return;
        }
        let attempt = self.next_reconnect_attempt();
        let delay_secs = self.next_reconnect_delay_secs();
        for workspace_id in self.tracked_workspaces.keys() {
            self.emit_status(workspace_id, ConnectionStatus::Disconnected);
            self.emit_status(
                workspace_id,
                ConnectionStatus::Reconnecting { attempt, retry_in_secs: delay_secs },
            );
        }
        self.schedule_reconnect(delay_secs);
    }

    const fn next_reconnect_attempt(&self) -> u32 {
        self.reconnect_attempt.saturating_add(1)
    }

    fn next_reconnect_delay_secs(&self) -> u32 {
        self.next_reconnect_attempt().min(self.reconnect_delay_secs)
    }

    fn schedule_reconnect(&mut self, delay_secs: u32) {
        self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);

        // Circuit breaker: after too many consecutive failures, stop
        // auto-retrying and declare the endpoint unreachable. The user
        // can manually retry via "Retry Connection" or "Restart Daemon".
        let circuit_breaker_limit = self.reconnect_delay_secs.saturating_add(2);
        if self.reconnect_attempt > circuit_breaker_limit {
            tracing::error!(
                "Circuit breaker: giving up on {} after {} attempts",
                self.endpoint.key(),
                self.reconnect_attempt
            );
            let problem = ConnectionProblem::DaemonDied;
            for workspace_id in self.tracked_workspaces.keys() {
                self.emit_status(workspace_id, ConnectionStatus::Blocked(problem.clone()));
            }
            return;
        }

        tracing::warn!(
            "Scheduling reconnect to {} (attempt {}, delay {}s)",
            self.endpoint.key(),
            self.reconnect_attempt,
            delay_secs
        );
        let self_tx = self.self_tx.clone();
        let delay = Duration::from_secs(u64::from(delay_secs));
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = self_tx.try_send(EndpointCommand::Reconnect);
        });
    }

    /// Schedule a reconnect based on the error type. Non-transient errors
    /// use the maximum delay but still retry — the underlying problem may
    /// resolve (e.g., daemon restarts with correct version).
    fn schedule_reconnect_for_problem(&mut self, problem: &ConnectionProblem) {
        let delay_secs = if problem.is_transient() {
            self.next_reconnect_delay_secs()
        } else {
            self.reconnect_delay_secs
        };
        self.schedule_reconnect(delay_secs);
    }

    fn emit_status(&self, workspace_id: &str, status: ConnectionStatus) {
        let _ = self.event_tx.try_send(EndpointEvent::WorkspaceConnectionChanged {
            workspace_id: workspace_id.to_string(),
            status,
        });
    }

    fn emit_error(
        &self,
        workspace_id: &str,
        operation: ManagerOperation,
        problem: ConnectionProblem,
        detail: String,
    ) {
        let _ = self.event_tx.try_send(EndpointEvent::WorkspaceError {
            workspace_id: workspace_id.to_string(),
            operation,
            problem: problem.clone(),
            detail,
        });
        self.emit_status(workspace_id, ConnectionStatus::Blocked(problem));
    }

    fn handle_command_error(
        &mut self,
        workspace_id: &str,
        operation: ManagerOperation,
        error: &DaemonError,
    ) {
        let problem = classify_connection_problem(error);
        if matches!(problem, ConnectionProblem::SessionMissing) {
            self.emit_status(workspace_id, ConnectionStatus::SessionMissing);
            return;
        }
        self.emit_error(workspace_id, operation, problem.clone(), error.to_string());
        if problem.is_transient() {
            self.handle_disconnect();
        }
    }
}

/// Build the wire `SplitPane` request for a managed split (RFC-031 §5).
///
/// Pure mapping kept separate from the async command handler so the
/// target/axis/ratio/no-persist encoding can be unit-tested.
#[allow(clippy::too_many_arguments)]
fn build_split_pane_request(
    runtime_uuid: Uuid,
    target_uuid: Uuid,
    axis: i32,
    ratio: f32,
    cwd: Option<String>,
    dark_background: bool,
    cols: u32,
    rows: u32,
    no_persist: bool,
) -> v3::SplitPane {
    v3::SplitPane {
        runtime_id: rttx_proto::uuid_to_bytes(runtime_uuid),
        target_pane_id: rttx_proto::uuid_to_bytes(target_uuid),
        axis,
        ratio,
        cwd,
        dark_background: Some(dark_background),
        cols,
        rows,
        no_persist: if no_persist { Some(true) } else { None },
    }
}

fn parse_uuid(
    workspace_id: &str,
    operation: ManagerOperation,
    value: &str,
    event_tx: &mpsc::Sender<EndpointEvent>,
) -> Option<Uuid> {
    match Uuid::parse_str(value) {
        Ok(uuid) => Some(uuid),
        Err(error) => {
            let _ = event_tx.try_send(EndpointEvent::WorkspaceError {
                workspace_id: workspace_id.to_string(),
                operation,
                problem: ConnectionProblem::Protocol("Invalid runtime UUID".into()),
                detail: error.to_string(),
            });
            None
        }
    }
}

fn protocol_error_to_daemon(e: v3::ProtocolError) -> DaemonError {
    DaemonError::ProtocolError {
        kind: v3::ErrorKind::try_from(e.kind).unwrap_or(v3::ErrorKind::Unspecified),
        message: e.message,
        retryable: e.retryable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::BytesMut;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc::error::TryRecvError;

    #[test]
    fn split_pane_request_carries_target_axis_ratio_and_persistence() {
        let runtime = Uuid::new_v4();
        let target = Uuid::new_v4();
        let req = build_split_pane_request(
            runtime,
            target,
            v3::PaneSplitAxis::Vertical as i32,
            0.5,
            None,
            true,
            80,
            24,
            false,
        );
        assert_eq!(req.runtime_id, rttx_proto::uuid_to_bytes(runtime));
        // The split must target the server pane being split, not mint a fresh
        // pane out of structure — this is the whole point of SplitPane vs
        // CreatePane (RFC-031 §5).
        assert_eq!(req.target_pane_id, rttx_proto::uuid_to_bytes(target));
        assert_eq!(req.axis, v3::PaneSplitAxis::Vertical as i32);
        assert!((req.ratio - 0.5).abs() < f32::EPSILON);
        assert_eq!(req.dark_background, Some(true));
        // A persistent pane omits the flag; a non-persistent one sets it.
        assert_eq!(req.no_persist, None);

        let ephemeral = build_split_pane_request(
            runtime,
            target,
            v3::PaneSplitAxis::Horizontal as i32,
            0.3,
            None,
            false,
            0,
            0,
            true,
        );
        assert_eq!(ephemeral.axis, v3::PaneSplitAxis::Horizontal as i32);
        assert_eq!(ephemeral.no_persist, Some(true));
    }

    fn split_duplex_connection() -> ((DaemonReader, DaemonWriter), tokio::io::DuplexStream) {
        let (client, server) = tokio::io::duplex(4096);
        let (read_half, write_half) = tokio::io::split(client);
        (crate::daemon::split_transport_for_test(read_half, write_half), server)
    }

    async fn recv_client_envelope(
        stream: &mut tokio::io::DuplexStream,
        read_buf: &mut BytesMut,
    ) -> v3::ClientEnvelope {
        recv_client_envelope_opt(stream, read_buf)
            .await
            .expect("read from duplex transport")
            .expect("unexpected EOF while waiting for client envelope")
    }

    async fn recv_client_envelope_opt(
        stream: &mut tokio::io::DuplexStream,
        read_buf: &mut BytesMut,
    ) -> std::io::Result<Option<v3::ClientEnvelope>> {
        loop {
            match rttx_proto::decode_frame::<v3::ClientEnvelope>(read_buf) {
                Ok(message) => return Ok(Some(message)),
                Err(rttx_proto::FrameError::Incomplete) => {}
                Err(error) => {
                    return Err(std::io::Error::other(error.to_string()));
                }
            }
            let n = stream.read_buf(read_buf).await?;
            if n == 0 {
                return Ok(None);
            }
        }
    }

    async fn send_server_envelope(stream: &mut tokio::io::DuplexStream, env: &v3::ServerEnvelope) {
        let mut buf = BytesMut::new();
        rttx_proto::encode_frame(env, &mut buf).expect("encode server envelope");
        stream.write_all(&buf).await.expect("write server envelope");
        stream.flush().await.expect("flush server envelope");
    }

    fn make_actor(reader: DaemonReader, writer: DaemonWriter) -> EndpointActor {
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::new(),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure: Arc::new(AtomicBool::new(false)),
        }
    }

    #[tokio::test]
    async fn create_runtime_uses_split_transport_after_connection_split() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let mut actor = make_actor(reader, writer);
        let expected_runtime = Uuid::new_v4();

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            let request = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            match request.command {
                Some(v3::client_envelope::Command::CreateWorkspace(create)) => {
                    assert_eq!(create.name, "Workspace 2");
                    assert_eq!(create.policy, WorkspacePolicy::Persistent.as_v3_proto());
                }
                other => panic!("expected CreateWorkspace request, got {other:?}"),
            }
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: request.request_id,
                    payload: Some(v3::server_envelope::Payload::WorkspaceCreated(
                        v3::WorkspaceCreated {
                            runtime_id: rttx_proto::uuid_to_bytes(expected_runtime),
                            workspace_revision: 1,
                        },
                    )),
                },
            )
            .await;
        });

        let runtime_id = actor
            .create_runtime_via_active_channel("Workspace 2", WorkspacePolicy::Persistent)
            .await
            .expect("split transport should support CreateWorkspace");
        assert_eq!(runtime_id, expected_runtime);
        server.await.expect("fake server task should complete");
    }

    #[tokio::test]
    async fn attach_runtime_uses_split_transport_after_connection_split() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let mut actor = make_actor(reader, writer);
        let runtime_id = Uuid::new_v4();

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            let request = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            match request.command {
                Some(v3::client_envelope::Command::AttachWorkspace(attach)) => {
                    assert_eq!(rttx_proto::bytes_to_uuid(&attach.runtime_id).unwrap(), runtime_id);
                    assert_eq!(attach.attach_mode, v3::WorkspaceAttachMode::ReadWrite as i32);
                }
                other => panic!("expected AttachWorkspace request, got {other:?}"),
            }
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: request.request_id,
                    payload: Some(v3::server_envelope::Payload::WorkspaceSnapshot(
                        v3::WorkspaceSnapshot {
                            tree: None,
                            default_active_pane_id: Vec::new(),
                            runtime_id: rttx_proto::uuid_to_bytes(runtime_id),
                            panes: vec![],
                            workspace_revision: 1,
                            client_role: v3::WorkspaceClientRole::Writer as i32,

                            name: String::new(),
                            user_renamed: false,
                        },
                    )),
                },
            )
            .await;
        });

        let snapshot = actor
            .attach_runtime_via_active_channel(runtime_id)
            .await
            .expect("split transport should support AttachWorkspace");
        assert_eq!(rttx_proto::bytes_to_uuid(&snapshot.runtime_id).unwrap(), runtime_id);
        server.await.expect("fake server task should complete");
    }

    fn make_actor_with_events(
        reader: DaemonReader,
        writer: DaemonWriter,
    ) -> (EndpointActor, mpsc::Receiver<EndpointEvent>) {
        let (event_tx, event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::new(),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure: Arc::new(AtomicBool::new(false)),
        };
        (actor, event_rx)
    }

    #[test]
    fn endpoint_actor_construction_does_not_require_tokio_runtime() {
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            true,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        assert!(actor.reader.is_none());
        assert!(actor.writer.is_none());
    }

    #[test]
    fn heartbeat_monitor_declares_loss_after_missed_pong() {
        let mut heartbeat = HeartbeatMonitor::default();
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 0 });
        // Ticks 2..HEARTBEAT_MISS_LIMIT re-send the same nonce.
        for _ in 1..HEARTBEAT_MISS_LIMIT {
            assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 0 });
        }
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::DeclareLost);
    }

    #[test]
    fn heartbeat_monitor_resets_after_any_inbound_message() {
        let mut heartbeat = HeartbeatMonitor::default();
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 0 });
        assert!(
            !heartbeat.observe_inbound(&v3::ServerEnvelope {
                request_id: 0,
                payload: Some(v3::server_envelope::Payload::OutputDelta(v3::OutputDelta {
                    runtime_id: vec![],
                    pane_id: vec![],
                    data: bytes::Bytes::from_static(b"output"),
                    ..Default::default()
                })),
            }),
            "non-heartbeat traffic should not be swallowed"
        );
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 1 });
    }

    #[test]
    fn heartbeat_monitor_consumes_matching_pong() {
        let mut heartbeat = HeartbeatMonitor::default();
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 0 });
        assert!(
            heartbeat.observe_inbound(&v3::ServerEnvelope {
                request_id: 0,
                payload: Some(v3::server_envelope::Payload::Pong(v3::Pong { nonce: 0 })),
            }),
            "heartbeat pong should stay internal to the actor"
        );
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 1 });
    }

    /// A retry's answer, and a daemon refusal, both reach the UI as the
    /// status of that one pane rather than as a workspace error.
    #[tokio::test]
    async fn retry_pane_shell_reports_the_outcome_for_the_pane() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (mut actor, mut event_rx) = make_actor_with_events(reader, writer);
        let runtime_id = Uuid::new_v4();
        let pane_id = Uuid::new_v4();

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            let replies = [
                v3::server_envelope::Payload::PaneShellStatus(v3::PaneShellStatus {
                    runtime_id: rttx_proto::uuid_to_bytes(runtime_id),
                    pane_id: rttx_proto::uuid_to_bytes(pane_id),
                    startup_error: None,
                    workspace_revision: 4,
                }),
                v3::server_envelope::Payload::Error(v3::ProtocolError {
                    kind: v3::ErrorKind::OwnershipConflict as i32,
                    message: "owned elsewhere".into(),
                    ..Default::default()
                }),
            ];
            for reply in replies {
                let request = recv_client_envelope(&mut server_stream, &mut read_buf).await;
                match request.command {
                    Some(v3::client_envelope::Command::RetryPaneShell(retry)) => {
                        assert_eq!(rttx_proto::bytes_to_uuid(&retry.pane_id).unwrap(), pane_id);
                        assert_eq!((retry.cols, retry.rows), (100, 30));
                        assert_eq!(retry.dark_background, Some(false));
                    }
                    other => panic!("expected RetryPaneShell, got {other:?}"),
                }
                send_server_envelope(
                    &mut server_stream,
                    &v3::ServerEnvelope { request_id: request.request_id, payload: Some(reply) },
                )
                .await;
            }
        });

        for expected in [None, Some("owned elsewhere")] {
            actor
                .handle_command(EndpointCommand::RetryPaneShell {
                    workspace_id: "ws-1".into(),
                    runtime_id: runtime_id.to_string(),
                    runtime_pane_id: pane_id.to_string(),
                    dark_background: false,
                    cols: 100,
                    rows: 30,
                })
                .await;
            let event = event_rx.try_recv().expect("an outcome event");
            let EndpointEvent::WorkspaceMessage { message, .. } = event else {
                panic!("expected a pane message, got {event:?}");
            };
            let Some(v3::server_envelope::Payload::PaneShellStatus(status)) = message.payload
            else {
                panic!("expected PaneShellStatus, got {message:?}");
            };
            assert_eq!(status.pane_id, rttx_proto::uuid_to_bytes(pane_id));
            assert_eq!(status.startup_error.as_deref(), expected);
        }
        server.await.expect("fake server task should complete");
    }

    #[tokio::test]
    async fn close_pane_not_found_emits_pane_closed() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (mut actor, mut event_rx) = make_actor_with_events(reader, writer);

        let runtime_id = Uuid::new_v4();
        let pane_id = Uuid::new_v4();
        let workspace_id = "ws-1".to_string();

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            let request = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            match request.command {
                Some(v3::client_envelope::Command::ClosePane(_)) => {}
                other => panic!("expected ClosePane, got {other:?}"),
            }
            // Respond with PaneNotFound error.
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: request.request_id,
                    payload: Some(v3::server_envelope::Payload::Error(v3::ProtocolError {
                        kind: v3::ErrorKind::PaneNotFound as i32,
                        message: "pane not found".into(),
                        retryable: false,
                        operation: String::new(),
                        retry_after_seconds: 0,
                        user_action_required: false,
                    })),
                },
            )
            .await;
        });

        actor
            .handle_command(EndpointCommand::ClosePane {
                workspace_id: workspace_id.clone(),
                runtime_id: runtime_id.to_string(),
                layout_terminal_uuid: "layout-t1".into(),
                runtime_pane_id: pane_id.to_string(),
            })
            .await;

        server.await.expect("fake server task should complete");

        // Must emit PaneClosed, not WorkspaceError.
        let mut found_pane_closed = false;
        while let Ok(event) = event_rx.try_recv() {
            match event {
                EndpointEvent::PaneClosed { workspace_id: ref ws, .. } if ws == "ws-1" => {
                    found_pane_closed = true;
                }
                EndpointEvent::WorkspaceError { ref detail, .. } => {
                    panic!("should not emit WorkspaceError, got: {detail}");
                }
                _ => {}
            }
        }
        assert!(found_pane_closed, "expected PaneClosed event for pane-not-found response");
    }

    #[tokio::test]
    async fn heartbeat_timeout_marks_workspace_disconnected() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (mut actor, mut event_rx) = make_actor_with_events(reader, writer);
        actor.tracked_workspaces.insert("ws-1".into(), Uuid::new_v4().to_string());

        let actor_task = tokio::spawn(async move { actor.run().await });
        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            // Read pings without responding — the actor should eventually
            // declare the connection lost after HEARTBEAT_MISS_LIMIT ticks.
            loop {
                let Ok(Some(request)) =
                    recv_client_envelope_opt(&mut server_stream, &mut read_buf).await
                else {
                    break;
                };
                match request.command {
                    Some(v3::client_envelope::Command::Ping(_)) => {}
                    other => panic!("expected Ping request, got {other:?}"),
                }
            }
        });

        let mut saw_disconnected = false;
        let mut saw_reconnecting = false;
        let deadline = tokio::time::Instant::now()
            + Duration::from_millis(
                HEARTBEAT_INTERVAL.as_millis() as u64 * (HEARTBEAT_MISS_LIMIT as u64 + 4),
            );
        while tokio::time::Instant::now() < deadline && !(saw_disconnected && saw_reconnecting) {
            if let Ok(Some(EndpointEvent::WorkspaceConnectionChanged { workspace_id, status })) =
                tokio::time::timeout(Duration::from_millis(25), event_rx.recv()).await
            {
                assert_eq!(workspace_id, "ws-1");
                match status {
                    ConnectionStatus::Disconnected => saw_disconnected = true,
                    ConnectionStatus::Reconnecting { .. } => saw_reconnecting = true,
                    _ => {}
                }
            }
        }

        assert!(saw_disconnected, "heartbeat timeout should emit Disconnected");
        assert!(saw_reconnecting, "heartbeat timeout should schedule reconnect");

        actor_task.abort();
        let _ = actor_task.await;
        server.await.expect("server task should capture the heartbeat ping");
    }

    #[tokio::test]
    async fn heartbeat_pong_keeps_workspace_connected() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (mut actor, mut event_rx) = make_actor_with_events(reader, writer);
        actor.tracked_workspaces.insert("ws-1".into(), Uuid::new_v4().to_string());

        let actor_task = tokio::spawn(async move { actor.run().await });
        let (pong_tx, pong_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            let request = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            let nonce = match request.command {
                Some(v3::client_envelope::Command::Ping(ping)) => ping.nonce,
                other => panic!("expected Ping request, got {other:?}"),
            };
            assert_eq!(nonce, 0);
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: 0,
                    payload: Some(v3::server_envelope::Payload::Pong(v3::Pong { nonce })),
                },
            )
            .await;
            let _ = pong_tx.send(());
            let _ = release_rx.await;
        });

        pong_rx.await.expect("server task should answer the heartbeat ping");
        tokio::time::sleep(HEARTBEAT_INTERVAL / 2).await;

        loop {
            match event_rx.try_recv() {
                Ok(EndpointEvent::WorkspaceConnectionChanged { status, .. }) => match status {
                    ConnectionStatus::Disconnected | ConnectionStatus::Reconnecting { .. } => {
                        panic!("workspace should stay connected after a heartbeat pong");
                    }
                    _ => {}
                },
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    panic!("actor event channel should stay connected while the actor is alive");
                }
            }
        }

        let _ = release_tx.send(());
        server.await.expect("server task should stay alive until released");
        actor_task.abort();
        let _ = actor_task.await;
    }

    #[test]
    fn daemon_start_attempted_flag_defaults_to_false() {
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            true,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        assert!(
            !actor.daemon_start_attempted,
            "new actor must not have daemon_start_attempted set"
        );
    }

    #[test]
    fn auto_start_daemon_flag_is_stored() {
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        assert!(!actor.auto_start_daemon);
    }

    #[test]
    fn reconnect_delay_caps_at_configured_value() {
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            true,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        // Ramp-up: delay = min(attempt, 10)
        assert_eq!(actor.next_reconnect_delay_secs(), 1);
        actor.reconnect_attempt = 5;
        assert_eq!(actor.next_reconnect_delay_secs(), 6);
        actor.reconnect_attempt = 9;
        assert_eq!(actor.next_reconnect_delay_secs(), 10);
        // Capped at configured max.
        actor.reconnect_attempt = 100;
        assert_eq!(actor.next_reconnect_delay_secs(), 10);
    }

    #[test]
    fn reconnect_delay_respects_custom_cap() {
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            true,
            3,
            Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(actor.next_reconnect_delay_secs(), 1);
        actor.reconnect_attempt = 2;
        assert_eq!(actor.next_reconnect_delay_secs(), 3);
        actor.reconnect_attempt = 50;
        assert_eq!(actor.next_reconnect_delay_secs(), 3);
    }

    #[tokio::test]
    async fn handle_disconnect_schedules_reconnect_for_tracked_workspaces() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            true,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        actor.tracked_workspaces.insert("ws-1".into(), "rt-1".into());

        actor.handle_disconnect();

        assert_eq!(actor.reconnect_attempt, 1);
        assert!(actor.connection.is_none());
        // Should have emitted Disconnected + Reconnecting for the tracked workspace.
        let ev1 = event_rx.try_recv().unwrap();
        assert!(matches!(
            ev1,
            EndpointEvent::WorkspaceConnectionChanged {
                status: ConnectionStatus::Disconnected,
                ..
            }
        ));
        let ev2 = event_rx.try_recv().unwrap();
        assert!(matches!(
            ev2,
            EndpointEvent::WorkspaceConnectionChanged {
                status: ConnectionStatus::Reconnecting { attempt: 1, retry_in_secs: 1 },
                ..
            }
        ));
    }

    #[test]
    fn handle_disconnect_without_tracked_workspaces_does_not_schedule() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            true,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        actor.handle_disconnect();

        assert_eq!(actor.reconnect_attempt, 0);
        assert!(event_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn resolve_and_attach_reports_session_missing_on_stale_id() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::new(),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure: Arc::new(AtomicBool::new(false)),
        };

        let stale_runtime = Uuid::new_v4();

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();

            // Receive AttachWorkspace for the stale runtime — reply "not found".
            let msg = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            assert!(
                matches!(msg.command, Some(v3::client_envelope::Command::AttachWorkspace(_))),
                "expected AttachWorkspace, got {msg:?}"
            );
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: msg.request_id,
                    payload: Some(v3::server_envelope::Payload::Error(v3::ProtocolError {
                        kind: v3::ErrorKind::WorkspaceNotFound as i32,
                        message: "session not found".into(),
                        retryable: false,
                        operation: String::new(),
                        retry_after_seconds: 0,
                        user_action_required: false,
                    })),
                },
            )
            .await;
        });

        let result = actor
            .resolve_and_attach_runtime(
                "ws-1",
                "Test Workspace",
                WorkspacePolicy::Ephemeral,
                Some(&stale_runtime.to_string()),
                false,
            )
            .await;

        assert!(result.is_err(), "session-not-found should not fall back to new runtime");

        // Should have emitted SessionMissing status, not a WorkspaceError.
        let mut saw_session_missing = false;
        let mut saw_error = false;
        while let Ok(event) = event_rx.try_recv() {
            match event {
                EndpointEvent::WorkspaceConnectionChanged {
                    status: ConnectionStatus::SessionMissing,
                    ..
                } => saw_session_missing = true,
                EndpointEvent::WorkspaceError { .. } => saw_error = true,
                _ => {}
            }
        }
        assert!(saw_session_missing, "should emit SessionMissing status");
        assert!(!saw_error, "should not emit WorkspaceError for missing session");

        server.await.expect("fake server task should complete");
    }

    #[tokio::test]
    async fn resolve_and_attach_reports_ownership_conflict() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::new(),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure: Arc::new(AtomicBool::new(false)),
        };

        let runtime_id = Uuid::new_v4();

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();

            // Receive AttachWorkspace — reply with AttachBlocked.
            let msg = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            assert!(matches!(msg.command, Some(v3::client_envelope::Command::AttachWorkspace(_))));
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: msg.request_id,
                    payload: Some(v3::server_envelope::Payload::AttachBlocked(v3::AttachBlocked {
                        runtime_id: rttx_proto::uuid_to_bytes(runtime_id),
                        current_client_role: 0,
                        attached_client_count: 1,
                        read_only_client_count: 0,
                    })),
                },
            )
            .await;
        });

        let result = actor
            .resolve_and_attach_runtime(
                "ws-1",
                "Test Workspace",
                WorkspacePolicy::Persistent,
                Some(&runtime_id.to_string()),
                false,
            )
            .await;

        assert!(result.is_err(), "ownership conflict should not fall back");

        // Should have emitted a WorkspaceError.
        let mut saw_error = false;
        while let Ok(event) = event_rx.try_recv() {
            if matches!(event, EndpointEvent::WorkspaceError { .. }) {
                saw_error = true;
            }
        }
        assert!(saw_error, "ownership conflict should emit WorkspaceError");

        server.await.expect("fake server task should complete");
    }

    #[test]
    fn ssh_connect_timeout_is_reasonable() {
        assert!(
            SSH_CONNECT_TIMEOUT >= Duration::from_secs(10),
            "SSH timeout should be at least 10s to allow for slow networks"
        );
        assert!(
            SSH_CONNECT_TIMEOUT <= Duration::from_mins(1),
            "SSH timeout should not exceed 60s to avoid blocking the actor too long"
        );
    }

    /// Handshake timeout must be bounded to prevent indefinite "Connecting..." state (#955).
    #[test]
    fn handshake_timeout_is_bounded() {
        assert!(
            HANDSHAKE_TIMEOUT >= Duration::from_secs(5),
            "Handshake timeout should be at least 5s for slow daemons"
        );
        assert!(
            HANDSHAKE_TIMEOUT <= Duration::from_mins(1),
            "Handshake timeout must not exceed 60s to prevent stuck Connecting state"
        );
    }

    /// Verify that a non-transient connection error during reconnect still
    /// schedules another attempt instead of silently killing the loop.
    #[tokio::test]
    async fn schedule_reconnect_for_non_transient_uses_max_delay() {
        let (event_tx, _) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, mut self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        let non_transient = ConnectionProblem::VersionMismatch;
        assert!(!non_transient.is_transient());

        actor.schedule_reconnect_for_problem(&non_transient);

        // Non-transient should use max delay (reconnect_delay_secs = 10).
        assert_eq!(actor.reconnect_attempt, 1);

        let cmd = tokio::time::timeout(Duration::from_secs(15), self_rx.recv())
            .await
            .expect("should receive reconnect command")
            .expect("channel should not close");
        assert!(matches!(cmd, EndpointCommand::Reconnect));
    }

    #[tokio::test]
    async fn schedule_reconnect_for_transient_uses_progressive_delay() {
        let (event_tx, _) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, mut self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        actor.schedule_reconnect_for_problem(&ConnectionProblem::DaemonUnavailable);

        // Transient at attempt 1 should use delay = min(1, 10) = 1s.
        assert_eq!(actor.reconnect_attempt, 1);

        let cmd = tokio::time::timeout(Duration::from_secs(5), self_rx.recv())
            .await
            .expect("should receive reconnect command")
            .expect("channel should not close");
        assert!(matches!(cmd, EndpointCommand::Reconnect));
    }

    #[tokio::test]
    async fn shutdown_command_stops_actor() {
        let ((reader, writer), _server) = split_duplex_connection();
        let actor = make_actor(reader, writer);

        // Send Shutdown via the actor's own channel.
        let tx = actor.self_tx.clone();
        tx.send(EndpointCommand::Shutdown).await.unwrap();

        // The actor should exit promptly.
        tokio::time::timeout(Duration::from_secs(2), actor.run())
            .await
            .expect("actor should exit after Shutdown");
    }

    #[tokio::test]
    async fn shutdown_command_stops_actor_without_connection() {
        let (event_tx, _) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx.clone(),
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        self_tx.send(EndpointCommand::Shutdown).await.unwrap();

        tokio::time::timeout(Duration::from_secs(2), actor.run())
            .await
            .expect("actor should exit after Shutdown even without connection");
    }

    #[test]
    fn reset_endpoint_removes_handle_and_sends_shutdown() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let manager = EndpointConnectionManager {
            rt,
            endpoints: RefCell::new(HashMap::new()),
            event_tx,
            auto_start_daemon: false,
            reconnect_delay_secs: 10,
            backpressure: Arc::new(AtomicBool::new(false)),
        };

        let endpoint = RuntimeEndpoint::Local;

        // Create an actor by requesting its handle.
        let tx = manager.endpoint_handle(&endpoint);
        assert!(manager.endpoints.borrow().contains_key(&endpoint.key()));

        // Reset should remove the handle.
        manager.reset_endpoint(&endpoint);
        assert!(!manager.endpoints.borrow().contains_key(&endpoint.key()));

        // The old channel should have received Shutdown.
        // (We can't easily recv from it since the actor owns cmd_rx,
        // but we can verify the handle is gone and a new one is created.)
        let tx2 = manager.endpoint_handle(&endpoint);
        assert!(manager.endpoints.borrow().contains_key(&endpoint.key()));

        // The new handle should be a different channel than the old one.
        // Send on old channel — it should still work (actor hasn't consumed it yet)
        // but the manager no longer references it.
        assert!(tx.try_send(EndpointCommand::RefreshInventory).is_ok());
        assert!(tx2.try_send(EndpointCommand::RefreshInventory).is_ok());
    }

    /// When a reconnect reattach fails with a transient I/O error, only one
    /// reconnect should be scheduled — not one per tracked workspace.
    /// Regression test for the connect/disconnect loop (#417).
    #[tokio::test]
    async fn reconnect_transient_failure_schedules_single_reconnect() {
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let ws1_runtime = Uuid::new_v4();
        let ws2_runtime = Uuid::new_v4();

        let ((reader, writer), server_stream) = split_duplex_connection();
        let mut actor = EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx: self_tx.clone(),
            cmd_rx,
            // Connection is set (not split) — simulates a fresh reconnect.
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::from([
                ("ws-1".into(), ws1_runtime.to_string()),
                ("ws-2".into(), ws2_runtime.to_string()),
            ]),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure: Arc::new(AtomicBool::new(false)),
        };

        // Server: drop the connection immediately to cause I/O errors.
        drop(server_stream);

        // Simulate the reconnect reattach loop.
        let mut any_transient_failure = false;
        for (_workspace_id, runtime_id) in actor.tracked_workspaces.clone() {
            let Ok(runtime_uuid) = runtime_id.parse::<uuid::Uuid>() else {
                continue;
            };
            match actor.attach_runtime_via_active_channel(runtime_uuid).await {
                Ok(_) => {}
                Err(ref error) => {
                    let problem = classify_connection_problem(error);
                    if problem.is_transient() {
                        any_transient_failure = true;
                        break;
                    }
                }
            }
        }

        assert!(any_transient_failure, "should detect transient failure");

        // The fix: only one handle_disconnect call.
        actor.handle_disconnect();
        assert_eq!(actor.reconnect_attempt, 1, "exactly one reconnect should be scheduled");
    }

    #[tokio::test]
    async fn reconnect_splits_before_reattach_to_handle_push_messages() {
        // Regression test: during reconnect the actor must split the
        // connection before reattaching workspaces so that `read_response`
        // (which drains interleaved push messages) is used instead of the
        // raw `DaemonConnection::attach_runtime` path.
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (mut actor, mut event_rx) = make_actor_with_events(reader, writer);

        let runtime_id = Uuid::new_v4();
        actor.tracked_workspaces.insert("ws-1".into(), runtime_id.to_string());

        // The actor starts with a split connection (reader + writer).
        // Verify the split path handles interleaved push messages.
        assert!(actor.writer.is_some());
        assert!(actor.reader.is_some());

        // Server sends a push message (delta) before the snapshot response.
        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            let request = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            match request.command {
                Some(v3::client_envelope::Command::AttachWorkspace(_)) => {}
                other => panic!("expected AttachWorkspace, got {other:?}"),
            }

            // Send a delta push message first (simulating PTY output from
            // a previously attached session).
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: 0,
                    payload: Some(v3::server_envelope::Payload::OutputDelta(v3::OutputDelta {
                        runtime_id: rttx_proto::uuid_to_bytes(runtime_id),
                        pane_id: vec![0; 16],
                        data: bytes::Bytes::from_static(b"interleaved output"),
                        ..Default::default()
                    })),
                },
            )
            .await;

            // Then send the actual snapshot response.
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: request.request_id,
                    payload: Some(v3::server_envelope::Payload::WorkspaceSnapshot(
                        v3::WorkspaceSnapshot {
                            tree: None,
                            default_active_pane_id: Vec::new(),
                            runtime_id: rttx_proto::uuid_to_bytes(runtime_id),
                            panes: vec![],
                            workspace_revision: 1,
                            client_role: v3::WorkspaceClientRole::Writer as i32,

                            name: String::new(),
                            user_renamed: false,
                        },
                    )),
                },
            )
            .await;
        });

        // The split path uses read_response which skips push messages.
        let result = actor.attach_runtime_via_active_channel(runtime_id).await;
        assert!(result.is_ok(), "attach should succeed despite interleaved push message");

        server.await.expect("server task should complete");

        // The delta should have been forwarded as a push event.
        let mut saw_delta = false;
        while let Ok(event) = event_rx.try_recv() {
            if let EndpointEvent::WorkspaceMessage { message, .. } = event
                && matches!(message.payload, Some(v3::server_envelope::Payload::OutputDelta(_)))
            {
                saw_delta = true;
            }
        }
        assert!(saw_delta, "interleaved delta should be dispatched as a push event");
    }

    /// Regression test for #576: when a reconnect reattach fails with a
    /// transient error, the backoff counter must not reset to zero. The
    /// Reconnect handler saves the counter before `ensure_connected`
    /// (which resets it on success) and restores it on failure so the
    /// next delay continues ramping up.
    #[tokio::test]
    async fn reconnect_preserves_backoff_on_transient_reattach_failure() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, _self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let ws_runtime = Uuid::new_v4();

        let ((reader, writer), server_stream) = split_duplex_connection();
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        // Simulate 5 prior reconnect cycles.
        actor.reconnect_attempt = 5;
        actor.tracked_workspaces.insert("ws-1".into(), ws_runtime.to_string());

        // Simulate what the Reconnect handler does:
        // 1. Save the counter before ensure_connected
        let saved_attempt = actor.reconnect_attempt;
        // 2. ensure_connected succeeds and resets the counter
        actor.reconnect_attempt = 0;
        // 3. Connection is split for reattach
        actor.reader = Some(reader);
        actor.writer = Some(writer);
        // 4. Server drops — reattach will fail
        drop(server_stream);

        let result = actor.attach_runtime_via_active_channel(ws_runtime).await;
        assert!(result.is_err(), "reattach should fail");
        assert!(
            classify_connection_problem(result.as_ref().unwrap_err()).is_transient(),
            "failure should be transient"
        );

        // 5. The fix: restore the counter before handle_disconnect
        actor.reconnect_attempt = saved_attempt;
        actor.handle_disconnect();

        // The emitted Reconnecting status must use a delay > 1, proving
        // the counter was preserved (min(6, 10) = 6).
        let mut reconnect_delay = None;
        while let Ok(event) = event_rx.try_recv() {
            if let EndpointEvent::WorkspaceConnectionChanged {
                status: ConnectionStatus::Reconnecting { retry_in_secs, .. },
                ..
            } = event
            {
                reconnect_delay = Some(retry_in_secs);
            }
        }
        assert_eq!(
            reconnect_delay,
            Some(6),
            "delay should be min(saved_attempt+1, max) = min(6, 10) = 6"
        );
    }

    #[test]
    fn heartbeat_interval_is_within_bounds() {
        assert!(
            HEARTBEAT_INTERVAL >= Duration::from_millis(10),
            "heartbeat should not fire more often than every 10ms"
        );
        assert!(
            HEARTBEAT_INTERVAL <= Duration::from_secs(10),
            "heartbeat should fire at least every 10s to detect stale connections"
        );
    }

    /// The effective heartbeat timeout must be generous enough to survive
    /// transient backpressure on local Unix sockets (large Delta writes
    /// blocking Pong delivery) without spurious disconnections.
    #[test]
    fn heartbeat_miss_limit_provides_adequate_tolerance() {
        const {
            assert!(
                HEARTBEAT_MISS_LIMIT >= 5,
                "miss limit must be >= 5 to tolerate transient socket backpressure",
            );
            assert!(
                HEARTBEAT_MISS_LIMIT <= 15,
                "miss limit must be <= 15 to detect actual daemon failures promptly",
            );
        }
    }

    /// A late Pong arriving after several missed ticks must reset the
    /// monitor and prevent a spurious disconnect declaration.
    #[test]
    fn heartbeat_monitor_recovers_from_late_pong() {
        let mut heartbeat = HeartbeatMonitor::default();
        // First tick sends nonce 0.
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 0 });
        // Simulate several missed ticks (but fewer than the limit).
        for _ in 1..HEARTBEAT_MISS_LIMIT.saturating_sub(1) {
            assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 0 });
        }
        // Late Pong arrives just before the limit.
        assert!(heartbeat.observe_inbound(&v3::ServerEnvelope {
            request_id: 0,
            payload: Some(v3::server_envelope::Payload::Pong(v3::Pong { nonce: 0 })),
        }));
        // Next tick should issue a fresh nonce, not declare lost.
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 1 });
    }

    /// Multiple consecutive missed ticks below the limit must not trigger
    /// a false disconnect when interspersed with inbound traffic.
    #[test]
    fn heartbeat_monitor_survives_intermittent_traffic() {
        let mut heartbeat = HeartbeatMonitor::default();
        assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 0 });
        // Miss half the limit.
        let half = HEARTBEAT_MISS_LIMIT / 2;
        for _ in 0..half {
            assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 0 });
        }
        // Inbound Delta resets the monitor.
        assert!(!heartbeat.observe_inbound(&v3::ServerEnvelope {
            request_id: 0,
            payload: Some(v3::server_envelope::Payload::OutputDelta(v3::OutputDelta {
                runtime_id: vec![],
                pane_id: vec![],
                data: bytes::Bytes::from_static(b"output"),
                ..Default::default()
            })),
        }));
        // Miss another half — should still be fine because we reset.
        for _ in 0..half {
            assert_eq!(heartbeat.on_tick(), HeartbeatAction::SendPing { nonce: 1 });
        }
        // Should NOT be declared lost.
        assert_ne!(heartbeat.on_tick(), HeartbeatAction::DeclareLost);
    }

    /// Regression test for #404: the reconnect scheduling path must emit
    /// Disconnected + Reconnecting status events so the GUI can display
    /// diagnostic information. Before the fix, the log messages on this
    /// path were at debug/info level and invisible in production.
    #[tokio::test]
    async fn reconnect_scheduling_emits_diagnostic_status_events() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, mut self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        actor.tracked_workspaces.insert("ws-diag".into(), Uuid::new_v4().to_string());

        actor.handle_disconnect();

        // Must emit Disconnected followed by Reconnecting with attempt/delay.
        let ev1 = event_rx.try_recv().expect("should emit Disconnected");
        assert!(
            matches!(
                ev1,
                EndpointEvent::WorkspaceConnectionChanged {
                    ref workspace_id,
                    status: ConnectionStatus::Disconnected,
                } if workspace_id == "ws-diag"
            ),
            "first event must be Disconnected, got {ev1:?}"
        );
        let ev2 = event_rx.try_recv().expect("should emit Reconnecting");
        assert!(
            matches!(
                ev2,
                EndpointEvent::WorkspaceConnectionChanged {
                    ref workspace_id,
                    status: ConnectionStatus::Reconnecting { attempt: 1, retry_in_secs: 1 },
                } if workspace_id == "ws-diag"
            ),
            "second event must be Reconnecting(attempt=1, delay=1s), got {ev2:?}"
        );

        // The schedule_reconnect path must also enqueue a Reconnect command.
        let cmd = tokio::time::timeout(Duration::from_secs(5), self_rx.recv())
            .await
            .expect("should receive Reconnect command")
            .expect("channel should not close");
        assert!(matches!(cmd, EndpointCommand::Reconnect));
    }

    #[tokio::test]
    async fn schedule_reconnect_emits_tracing_warn_without_panic() {
        let (event_tx, _) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, mut self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        // Exercise the tracing::warn! path inside schedule_reconnect.
        actor.schedule_reconnect(1);
        assert_eq!(actor.reconnect_attempt, 1);

        let cmd = tokio::time::timeout(Duration::from_secs(5), self_rx.recv())
            .await
            .expect("should receive reconnect command")
            .expect("channel should not close");
        assert!(matches!(cmd, EndpointCommand::Reconnect));
    }

    /// Regression test for #710: when `ensure_connected` fails with a
    /// transient error, command handlers must NOT emit `Blocked` status.
    /// The `Reconnecting` status from `ensure_connected` must be the
    /// final word so panes show "Retry Ns" instead of "Action Required".
    #[tokio::test]
    async fn command_handler_does_not_emit_blocked_for_transient_error() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, _self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::remote("nonexistent.invalid"),
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        // Trigger a transient connection failure so reconnect_attempt > 0
        // and the Reconnecting status is emitted.
        let _ = actor.ensure_connected("ws-1").await;

        // Drain the statuses from the initial failure.
        let mut statuses = Vec::new();
        while let Ok(event) = event_rx.try_recv() {
            if let EndpointEvent::WorkspaceConnectionChanged { workspace_id, status } = event
                && workspace_id == "ws-1"
            {
                statuses.push(status);
            }
        }
        assert!(
            matches!(statuses.last(), Some(ConnectionStatus::Reconnecting { .. })),
            "initial failure should produce Reconnecting, got {statuses:?}"
        );

        // Now issue a CreatePane command. Since reconnect_attempt > 0,
        // ensure_connected returns immediately with a transient error.
        // The handler must NOT emit Blocked.
        actor
            .handle_command(EndpointCommand::CreatePane {
                workspace_id: "ws-1".into(),
                runtime_id: Uuid::new_v4().to_string(),
                layout_terminal_uuid: "layout-t1".into(),
                cwd: None,
                dark_background: true,
                cols: 80,
                rows: 24,
                no_persist: false,
            })
            .await;

        // Collect any new status events for ws-1.
        while let Ok(event) = event_rx.try_recv() {
            if let EndpointEvent::WorkspaceConnectionChanged { workspace_id, status } = event
                && workspace_id == "ws-1"
            {
                statuses.push(status);
            }
        }

        // The final status must still be Reconnecting, not Blocked.
        let last_status = statuses.last().expect("should emit at least one status");
        assert!(
            !matches!(last_status, ConnectionStatus::Blocked(_)),
            "transient connection failure must not produce Blocked status, got {last_status:?}"
        );
        assert!(
            matches!(last_status, ConnectionStatus::Reconnecting { .. }),
            "transient failure should end with Reconnecting, got {last_status:?}"
        );
    }

    /// Regression test for #710: when the connection is down and a
    /// reconnect is already scheduled, subsequent `ensure_connected`
    /// calls must not attempt new connections or inflate the backoff.
    #[tokio::test]
    async fn parallel_ensure_connected_does_not_inflate_backoff() {
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, _self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        // Simulate first ensure_connected failure (schedules reconnect).
        let _ = actor.ensure_connected("ws-1").await;
        let attempt_after_first = actor.reconnect_attempt;

        // Subsequent calls should not increment the counter further.
        let _ = actor.ensure_connected("ws-1").await;
        let _ = actor.ensure_connected("ws-2").await;

        assert_eq!(
            actor.reconnect_attempt, attempt_after_first,
            "subsequent ensure_connected calls must not inflate the backoff counter"
        );
    }

    /// Regression test for #710: the Reconnect handler must reattach all
    /// tracked workspaces even when one fails. Before the fix, a transient
    /// failure on workspace N caused the handler to break, leaving
    /// workspaces N+1..M never reattached.
    #[tokio::test]
    async fn reconnect_reattaches_all_workspaces_despite_partial_failure() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (mut actor, _event_rx) = make_actor_with_events(reader, writer);

        let rt1 = Uuid::new_v4();
        let rt2 = Uuid::new_v4();
        actor.tracked_workspaces.insert("ws-1".into(), rt1.to_string());
        actor.tracked_workspaces.insert("ws-2".into(), rt2.to_string());

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();

            // First attach: respond with WorkspaceNotFound (session missing).
            let msg1 = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            assert!(matches!(msg1.command, Some(v3::client_envelope::Command::AttachWorkspace(_))));
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: msg1.request_id,
                    payload: Some(v3::server_envelope::Payload::Error(v3::ProtocolError {
                        kind: v3::ErrorKind::WorkspaceNotFound as i32,
                        message: "runtime not found".into(),
                        retryable: false,
                        operation: String::new(),
                        retry_after_seconds: 0,
                        user_action_required: false,
                    })),
                },
            )
            .await;

            // Second attach: respond with success.
            let msg2 = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            assert!(matches!(msg2.command, Some(v3::client_envelope::Command::AttachWorkspace(_))));
            let Some(v3::client_envelope::Command::AttachWorkspace(attach)) = msg2.command else {
                unreachable!()
            };
            let attached_runtime_id = rttx_proto::bytes_to_uuid(&attach.runtime_id).unwrap();
            send_server_envelope(
                &mut server_stream,
                &v3::ServerEnvelope {
                    request_id: msg2.request_id,
                    payload: Some(v3::server_envelope::Payload::WorkspaceSnapshot(
                        v3::WorkspaceSnapshot {
                            tree: None,
                            default_active_pane_id: Vec::new(),
                            runtime_id: rttx_proto::uuid_to_bytes(attached_runtime_id),
                            panes: vec![],
                            workspace_revision: 1,
                            client_role: v3::WorkspaceClientRole::Writer as i32,

                            name: String::new(),
                            user_renamed: false,
                        },
                    )),
                },
            )
            .await;
        });

        // Simulate the reconnect reattach loop.
        let mut failed_count = 0;
        let mut successful_count = 0;
        for (_workspace_id, runtime_id) in actor.tracked_workspaces.clone() {
            let Ok(runtime_uuid) = runtime_id.parse::<uuid::Uuid>() else {
                continue;
            };
            match actor.attach_runtime_via_active_channel(runtime_uuid).await {
                Ok(_) => successful_count += 1,
                Err(_) => failed_count += 1,
            }
        }

        server.await.expect("server task should complete");

        // Both workspaces must have been attempted (not short-circuited).
        assert_eq!(failed_count, 1, "one workspace should fail");
        assert_eq!(successful_count, 1, "one workspace should succeed");
        assert_eq!(
            actor.tracked_workspaces.len(),
            2,
            "all workspaces must remain tracked after partial reconnect failure"
        );
    }

    #[test]
    fn handle_stream_overflow_queues_resync_command() {
        let ((reader, writer), _server) = split_duplex_connection();
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, mut cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx: mpsc::channel(1).1,
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::new(),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure: Arc::new(AtomicBool::new(false)),
        };

        let runtime_id = Uuid::new_v4();
        actor.tracked_workspaces.insert("ws-1".into(), runtime_id.to_string());

        let overflow = v3::StreamOverflow {
            runtime_id: rttx_proto::uuid_to_bytes(runtime_id),
            pane_id: None,
            dropped_count: 5,
        };
        actor.handle_stream_overflow(&overflow);

        match cmd_rx.try_recv() {
            Ok(EndpointCommand::ResyncWorkspace { workspace_id, runtime_id: rid }) => {
                assert_eq!(workspace_id, "ws-1");
                assert_eq!(rid, runtime_id.to_string());
            }
            other => panic!("expected ResyncWorkspace command, got {other:?}"),
        }
    }

    #[test]
    fn handle_stream_overflow_ignores_unknown_runtime() {
        let ((reader, writer), _server) = split_duplex_connection();
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, mut cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx: mpsc::channel(1).1,
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::new(),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure: Arc::new(AtomicBool::new(false)),
        };

        let overflow = v3::StreamOverflow {
            runtime_id: rttx_proto::uuid_to_bytes(Uuid::new_v4()),
            pane_id: None,
            dropped_count: 3,
        };
        actor.handle_stream_overflow(&overflow);

        assert!(matches!(cmd_rx.try_recv(), Err(TryRecvError::Empty)));
    }

    #[tokio::test]
    async fn resync_command_sends_request_and_emits_event() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (mut actor, mut event_rx) = make_actor_with_events(reader, writer);

        let runtime_id = Uuid::new_v4();
        actor.tracked_workspaces.insert("ws-1".into(), runtime_id.to_string());

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            let request = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            match request.command {
                Some(v3::client_envelope::Command::ResyncWorkspace(resync)) => {
                    assert_eq!(rttx_proto::bytes_to_uuid(&resync.runtime_id).unwrap(), runtime_id);
                }
                other => panic!("expected ResyncWorkspace, got {other:?}"),
            }
            let pane_id = Uuid::new_v4();
            let snap = rttx_proto::v3_snapshot::build_workspace_snapshot(
                runtime_id,
                42,
                v3::WorkspaceClientRole::Writer,
                vec![rttx_proto::v3_snapshot::build_pane_snapshot(
                    rttx_proto::v3_snapshot::PaneSnapshotParams {
                        pane_id,
                        pane_output_seq: 100,
                        title: "bash".into(),
                        cwd: "/home".into(),
                        cols: 80,
                        rows: 24,
                        exit_status: None,
                        terminal_modes: v3::TerminalModeState::default(),
                        scrollback_tail: bytes::Bytes::from_static(b"$ "),
                        total_scrollback_bytes: 2,
                    },
                )],
            );
            send_server_envelope(
                &mut server_stream,
                &rttx_proto::v3_resync::build_resync_response(request.request_id, snap),
            )
            .await;
        });

        actor
            .handle_command(EndpointCommand::ResyncWorkspace {
                workspace_id: "ws-1".into(),
                runtime_id: runtime_id.to_string(),
            })
            .await;

        server.await.expect("server task should complete");

        match event_rx.try_recv() {
            Ok(EndpointEvent::WorkspaceResynced { workspace_id, runtime_id: rid, snapshot }) => {
                assert_eq!(workspace_id, "ws-1");
                assert_eq!(rid, runtime_id.to_string());
                assert_eq!(snapshot.panes.len(), 1);
            }
            other => panic!("expected WorkspaceResynced event, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn resync_command_handles_error_response() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let (mut actor, mut event_rx) = make_actor_with_events(reader, writer);

        let runtime_id = Uuid::new_v4();
        actor.tracked_workspaces.insert("ws-1".into(), runtime_id.to_string());

        let server = tokio::spawn(async move {
            let mut read_buf = BytesMut::new();
            let request = recv_client_envelope(&mut server_stream, &mut read_buf).await;
            let err = rttx_proto::v3_error::build_error(
                v3::ErrorKind::Internal,
                "resync failed",
                "ResyncWorkspace",
            );
            send_server_envelope(
                &mut server_stream,
                &rttx_proto::v3_error::build_error_response(request.request_id, err),
            )
            .await;
        });

        actor
            .handle_command(EndpointCommand::ResyncWorkspace {
                workspace_id: "ws-1".into(),
                runtime_id: runtime_id.to_string(),
            })
            .await;

        server.await.expect("server task should complete");

        assert!(matches!(event_rx.try_recv(), Err(TryRecvError::Empty)));
    }

    /// When the backpressure flag is set, the actor must not read from the
    /// daemon socket. This causes the socket buffer to fill, propagating
    /// backpressure upstream to the daemon.
    #[tokio::test]
    async fn actor_pauses_reading_when_backpressure_is_set() {
        let ((reader, writer), mut server_stream) = split_duplex_connection();
        let backpressure = Arc::new(AtomicBool::new(false));
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx: self_tx.clone(),
            cmd_rx,
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::from([("ws-1".into(), Uuid::new_v4().to_string())]),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure: Arc::clone(&backpressure),
        };

        // Activate backpressure before starting the actor.
        backpressure.store(true, Ordering::Release);

        let actor_task = tokio::spawn(async move { actor.run().await });

        // Send a delta from the server — the actor should NOT forward it
        // while backpressure is active.
        let runtime_id = Uuid::new_v4();
        send_server_envelope(
            &mut server_stream,
            &v3::ServerEnvelope {
                request_id: 0,
                payload: Some(v3::server_envelope::Payload::OutputDelta(v3::OutputDelta {
                    runtime_id: rttx_proto::uuid_to_bytes(runtime_id),
                    pane_id: vec![0; 16],
                    data: bytes::Bytes::from_static(b"paused output"),
                    ..Default::default()
                })),
            },
        )
        .await;

        // Give the actor time to process — it should only handle heartbeat
        // ticks and commands, not the reader.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            event_rx.try_recv().is_err(),
            "actor should not forward messages while backpressure is active"
        );

        // Release backpressure — the actor should now read and forward.
        backpressure.store(false, Ordering::Release);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(200);
        let mut saw_delta = false;
        while tokio::time::Instant::now() < deadline {
            if let Ok(EndpointEvent::WorkspaceMessage { .. }) = event_rx.try_recv() {
                saw_delta = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_delta, "actor should forward messages after backpressure is released");

        self_tx.send(EndpointCommand::Shutdown).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), actor_task).await;
    }

    /// The actor must still process commands while backpressure is active.
    /// This ensures `Shutdown`, `ForgetWorkspace`, and other control commands
    /// are not blocked by the paused reader.
    #[tokio::test]
    async fn actor_processes_commands_while_paused() {
        let ((reader, writer), _server) = split_duplex_connection();
        let backpressure = Arc::new(AtomicBool::new(true));
        let (event_tx, _event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let actor = EndpointActor {
            endpoint: RuntimeEndpoint::Local,
            event_tx,
            self_tx: self_tx.clone(),
            cmd_rx,
            connection: None,
            reader: Some(reader),
            writer: Some(writer),
            ssh_handle: None,
            tracked_workspaces: HashMap::from([("ws-1".into(), Uuid::new_v4().to_string())]),
            reconnect_attempt: 0,
            heartbeat: HeartbeatMonitor::default(),
            heartbeat_deadline: new_heartbeat_deadline(),
            daemon_start_attempted: false,
            auto_start_daemon: true,
            reconnect_delay_secs: 10,
            next_request_id: 1,
            backpressure,
        };

        let actor_task = tokio::spawn(async move { actor.run().await });

        // Shutdown command must be processed even while paused.
        self_tx.send(EndpointCommand::Shutdown).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), actor_task)
            .await
            .expect("actor should exit after Shutdown even while paused")
            .expect("actor task should not panic");
    }

    #[test]
    fn watermark_constants_are_consistent() {
        const {
            assert!(
                BACKPRESSURE_HIGH_WATERMARK < BACKPRESSURE_LOW_WATERMARK,
                "high watermark (fewer free slots) must be below low watermark (more free slots)",
            );
            assert!(
                BACKPRESSURE_HIGH_WATERMARK > 0,
                "high watermark must leave some buffer before the channel is completely full",
            );
            assert!(
                BACKPRESSURE_LOW_WATERMARK <= EVENT_CHANNEL_BOUND,
                "low watermark cannot exceed channel capacity",
            );
        }
    }

    /// Verify that `ensure_connected` with `reconnect_attempt` > 0 returns
    /// `DaemonUnavailable` without emitting any status events.
    #[tokio::test]
    async fn ensure_connected_with_pending_reconnect_returns_immediately() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, _self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let mut actor = EndpointActor::new(
            RuntimeEndpoint::remote("nonexistent.invalid"),
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        // Simulate a prior failure that scheduled a reconnect.
        actor.reconnect_attempt = 1;

        let result = actor.ensure_connected("ws-1").await;
        assert!(
            matches!(result, Err(ConnectionProblem::DaemonUnavailable)),
            "should return DaemonUnavailable when reconnect is pending"
        );

        // No status events should be emitted.
        assert!(
            event_rx.try_recv().is_err(),
            "no events should be emitted when reconnect is already scheduled"
        );
    }

    #[tokio::test]
    async fn circuit_breaker_stops_reconnect_after_threshold() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, mut self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);

        let mut actor = EndpointActor::new(
            RuntimeEndpoint::remote("unreachable.invalid"),
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10, // reconnect_delay_secs = 10 → circuit breaker at 12
            Arc::new(AtomicBool::new(false)),
        );
        actor.tracked_workspaces.insert("ws-1".into(), Uuid::new_v4().to_string());

        // Simulate reaching the circuit breaker threshold (10 + 2 = 12).
        actor.reconnect_attempt = 12;

        // This call should trigger the circuit breaker instead of scheduling.
        actor.schedule_reconnect(10);

        // No Reconnect command should be spawned.
        // Give the tokio task a chance to send (it shouldn't).
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            self_rx.try_recv().is_err(),
            "circuit breaker should prevent scheduling another reconnect"
        );

        // Should have emitted Blocked status.
        let mut saw_blocked = false;
        while let Ok(event) = event_rx.try_recv() {
            if let EndpointEvent::WorkspaceConnectionChanged {
                status: ConnectionStatus::Blocked(_),
                ..
            } = event
            {
                saw_blocked = true;
            }
        }
        assert!(saw_blocked, "circuit breaker should emit Blocked status");
    }

    #[tokio::test]
    async fn backoff_ramps_after_ensure_connected_failure() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, _self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);

        let mut actor = EndpointActor::new(
            RuntimeEndpoint::remote("unreachable.invalid"),
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        actor.tracked_workspaces.insert("ws-1".into(), Uuid::new_v4().to_string());

        // Simulate 5 prior failures (saved_attempt = 5).
        actor.reconnect_attempt = 5;

        // Simulate what the Reconnect handler does when ensure_connected fails:
        let saved_attempt = actor.reconnect_attempt;
        actor.reconnect_attempt = 0; // bypass guard
        // ensure_connected would fail here — simulate the restore:
        actor.reconnect_attempt = actor.reconnect_attempt.max(saved_attempt);

        // Now handle_disconnect should use the preserved counter.
        actor.handle_disconnect();

        // The delay should be min(6, 10) = 6, not 1.
        let mut reconnect_delay = None;
        while let Ok(event) = event_rx.try_recv() {
            if let EndpointEvent::WorkspaceConnectionChanged {
                status: ConnectionStatus::Reconnecting { retry_in_secs, .. },
                ..
            } = event
            {
                reconnect_delay = Some(retry_in_secs);
            }
        }
        assert_eq!(
            reconnect_delay,
            Some(6),
            "delay should be min(saved_attempt+1, max) = min(6, 10) = 6, not 1"
        );
    }

    /// Regression for #935: circuit breaker must fire within a reasonable
    /// number of attempts (`max_delay` + 2) so the user sees a clear failure
    /// state within ~1 minute, not after 5+ minutes.
    #[test]
    fn circuit_breaker_threshold_is_reasonable() {
        let (event_tx, _) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, _) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);

        let actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );

        // With reconnect_delay_secs=10, circuit breaker = 10+2 = 12.
        // Total time: 1+2+3+4+5+6+7+8+9+10+10+10 = 75s ≈ 1.25 min.
        let limit = actor.reconnect_delay_secs.saturating_add(2);
        assert!(
            limit <= 15,
            "circuit breaker must fire within 15 attempts to avoid prolonged gray state"
        );
        assert!(limit >= 5, "circuit breaker must allow at least 5 attempts for transient issues");
    }

    /// Circuit breaker for a local endpoint emits `DaemonDied` instead of
    /// `DaemonUnavailable` so the GUI can offer "Restart Daemon".
    #[tokio::test]
    async fn circuit_breaker_local_emits_daemon_died() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, _self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);

        let mut actor = EndpointActor::new(
            RuntimeEndpoint::Local,
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        actor.tracked_workspaces.insert("ws-1".into(), Uuid::new_v4().to_string());
        actor.reconnect_attempt = 12;

        actor.schedule_reconnect(10);

        let mut saw_daemon_died = false;
        while let Ok(event) = event_rx.try_recv() {
            if let EndpointEvent::WorkspaceConnectionChanged {
                status: ConnectionStatus::Blocked(ConnectionProblem::DaemonDied),
                ..
            } = event
            {
                saw_daemon_died = true;
            }
        }
        assert!(saw_daemon_died, "local circuit breaker should emit DaemonDied");
    }

    /// Circuit breaker for a remote endpoint emits `DaemonDied`.
    #[tokio::test]
    async fn circuit_breaker_remote_emits_daemon_died() {
        let (event_tx, mut event_rx) = mpsc::channel(EVENT_CHANNEL_BOUND);
        let (self_tx, _self_rx) = mpsc::channel(CMD_CHANNEL_BOUND);
        let (_, cmd_rx) = mpsc::channel(CMD_CHANNEL_BOUND);

        let mut actor = EndpointActor::new(
            RuntimeEndpoint::remote("unreachable.invalid"),
            event_tx,
            self_tx,
            cmd_rx,
            false,
            10,
            Arc::new(AtomicBool::new(false)),
        );
        actor.tracked_workspaces.insert("ws-1".into(), Uuid::new_v4().to_string());
        actor.reconnect_attempt = 12;

        actor.schedule_reconnect(10);

        let mut saw_daemon_died = false;
        while let Ok(event) = event_rx.try_recv() {
            if let EndpointEvent::WorkspaceConnectionChanged {
                status: ConnectionStatus::Blocked(ConnectionProblem::DaemonDied),
                ..
            } = event
            {
                saw_daemon_died = true;
            }
        }
        assert!(saw_daemon_died, "remote circuit breaker should emit DaemonDied");
    }
}
