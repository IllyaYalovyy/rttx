//! The worker: serves clients and runs the panes.
//!
//! Everything here runs on one thread. Each pane and each client connection
//! is a task; they meet in [`Shared`], which knows every pane and every
//! client and passes messages between them.

mod client;
mod pane;
mod rerun;
mod shell;
mod store;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rttx_proto::ids::{ClientId, PaneId};
use rttx_proto::message::{Event, PaneInfo, ServerConfig, ServerMessage, StopReason};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::paths::Paths;
use crate::wire::{self, Exit, ToKeeper, ToWorker};

/// How long panes get to save themselves when the worker stops.
const SAVE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long restored panes get to start their programs before clients are
/// let in regardless.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long clients get to read the last messages.
const FAREWELL: Duration = Duration::from_millis(100);

/// A terminal the keeper already had when this worker started.
pub(crate) struct Adopted {
    pub(crate) master: OwnedFd,
    pub(crate) pid: u32,
    pub(crate) exit: Option<Exit>,
}

/// Why the worker stops.
pub(crate) enum Stop {
    /// A client asked for another build to take over.
    Upgrade(PathBuf),
    /// A client asked the server to stop.
    Shutdown { kill_panes: bool },
    /// The worker was told to terminate, as at system shutdown.
    Signal,
    /// The keeper is gone, and with it the terminals.
    KeeperGone,
}

struct Entry {
    commands: mpsc::UnboundedSender<pane::Command>,
    /// Present once the pane can be listed.
    info: Option<PaneInfo>,
}

struct Peer {
    /// Tells this connection apart from a later one of the same client.
    serial: u64,
    messages: mpsc::UnboundedSender<ServerMessage>,
}

/// What every task of the worker can reach.
pub(crate) struct Shared {
    pub(crate) paths: Paths,
    pub(crate) started_ms: u64,
    config: RefCell<ServerConfig>,
    panes: RefCell<BTreeMap<PaneId, Entry>>,
    clients: RefCell<HashMap<ClientId, Peer>>,
    serial: Cell<u64>,
    stop: RefCell<Option<Stop>>,
    /// Wakes the main loop: a stop was requested or the panes have settled.
    wake: Notify,
    stopping: Cell<bool>,
    /// Restored panes whose programs are still being started. Clients are
    /// not let in before these are done: the list of panes they get first
    /// must be complete.
    unsettled: Cell<usize>,
}

impl Shared {
    fn new(paths: Paths) -> Self {
        let config = std::fs::read(paths.config())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            paths,
            started_ms: now_ms(),
            config: RefCell::new(config),
            panes: RefCell::default(),
            clients: RefCell::default(),
            serial: Cell::new(0),
            stop: RefCell::default(),
            wake: Notify::new(),
            stopping: Cell::new(false),
            unsettled: Cell::new(0),
        }
    }

    /// The server's settings.
    pub(crate) fn config(&self) -> ServerConfig {
        self.config.borrow().clone()
    }

    /// Replaces and saves the server's settings.
    pub(crate) fn set_config(&self, config: ServerConfig) -> io::Result<()> {
        std::fs::write(self.paths.config(), serde_json::to_vec_pretty(&config)?)?;
        *self.config.borrow_mut() = config;
        Ok(())
    }

    /// Whether the worker is on its way out. What ends now is not an event
    /// of the session but of the shutdown.
    pub(crate) fn stopping(&self) -> bool {
        self.stopping.get()
    }

    /// Asks the worker to stop once the current request is answered.
    pub(crate) fn request_stop(&self, stop: Stop) {
        *self.stop.borrow_mut() = Some(stop);
        self.wake.notify_one();
    }

    /// Notes that a restored pane is not ready to be listed yet.
    pub(crate) fn unsettle(&self) {
        self.unsettled.set(self.unsettled.get() + 1);
    }

    /// Notes that such a pane is ready, or that waiting has gone on too long.
    pub(crate) fn settle(&self, all: bool) {
        let left = if all {
            0
        } else {
            self.unsettled.get().saturating_sub(1)
        };
        self.unsettled.set(left);
        if left == 0 {
            self.wake.notify_one();
        }
    }

    // Clients.

    /// Registers a connection; returns the serial that identifies it.
    pub(crate) fn join(
        &self,
        client: ClientId,
        messages: mpsc::UnboundedSender<ServerMessage>,
    ) -> u64 {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        self.clients
            .borrow_mut()
            .insert(client, Peer { serial, messages });
        serial
    }

    /// Forgets a connection and frees the panes its client held, unless the
    /// client has connected again in the meantime.
    pub(crate) fn leave(&self, client: ClientId, serial: u64) {
        let mut clients = self.clients.borrow_mut();
        if clients
            .get(&client)
            .is_none_or(|peer| peer.serial != serial)
        {
            return;
        }
        clients.remove(&client);
        drop(clients);
        for entry in self.panes.borrow().values() {
            let _ = entry.commands.send(pane::Command::Detach {
                client,
                reply: None,
            });
        }
    }

    /// Sends a message to one client, if it is connected.
    pub(crate) fn send(&self, client: ClientId, message: ServerMessage) {
        if let Some(peer) = self.clients.borrow().get(&client) {
            let _ = peer.messages.send(message);
        }
    }

    /// Sends an event to one client.
    pub(crate) fn event(&self, client: ClientId, event: Event) {
        self.send(client, ServerMessage::Event(event));
    }

    fn broadcast(&self, event: &Event) {
        for peer in self.clients.borrow().values() {
            let _ = peer.messages.send(ServerMessage::Event(event.clone()));
        }
    }

    // Panes.

    /// Makes a pane reachable. It is not listed until it publishes itself.
    pub(crate) fn enroll(&self, pane: PaneId, commands: mpsc::UnboundedSender<pane::Command>) {
        self.panes.borrow_mut().insert(
            pane,
            Entry {
                commands,
                info: None,
            },
        );
    }

    /// Records a pane's current description and tells every client.
    pub(crate) fn publish(&self, info: PaneInfo) {
        let mut panes = self.panes.borrow_mut();
        let Some(entry) = panes.get_mut(&info.id) else {
            return;
        };
        let event = match entry.info.replace(info.clone()) {
            None => Event::PaneAdded(info),
            Some(previous) if previous == info => return,
            Some(_) => Event::PaneChanged(info),
        };
        drop(panes);
        self.broadcast(&event);
    }

    /// Removes a pane and tells every client, if they knew it.
    pub(crate) fn retire(&self, pane: PaneId) {
        let entry = self.panes.borrow_mut().remove(&pane);
        if entry.is_some_and(|entry| entry.info.is_some()) {
            self.broadcast(&Event::PaneRemoved(pane));
        }
    }

    /// The way to send commands to a pane.
    pub(crate) fn pane(&self, pane: PaneId) -> Option<mpsc::UnboundedSender<pane::Command>> {
        self.panes
            .borrow()
            .get(&pane)
            .map(|entry| entry.commands.clone())
    }

    /// Description of one pane.
    pub(crate) fn info(&self, pane: PaneId) -> Option<PaneInfo> {
        self.panes
            .borrow()
            .get(&pane)
            .and_then(|entry| entry.info.clone())
    }

    /// Descriptions of all panes, oldest first.
    pub(crate) fn infos(&self) -> Vec<PaneInfo> {
        self.panes
            .borrow()
            .values()
            .filter_map(|entry| entry.info.clone())
            .collect()
    }

    fn keeper_said(&self, message: ToWorker, fd: Option<OwnedFd>) {
        let (pane, command) = match (message, fd) {
            (ToWorker::Spawned { pane, pid }, Some(master)) => {
                (pane, pane::Command::Spawned(Ok((master, pid))))
            }
            (ToWorker::SpawnFailed { pane, message }, _) => {
                (pane, pane::Command::Spawned(Err(message)))
            }
            (ToWorker::Exited { pane, exit }, _) => (pane, pane::Command::Exited(exit)),
            _ => return,
        };
        if let Some(commands) = self.pane(pane) {
            let _ = commands.send(command);
        }
    }

    /// Saves or ends the panes, says goodbye, and tells the keeper what next.
    async fn shut_down(&self, stop: Stop) {
        self.stopping.set(true);
        let panes: Vec<_> = self
            .panes
            .borrow()
            .values()
            .map(|entry| entry.commands.clone())
            .collect();
        let kill = matches!(stop, Stop::Shutdown { kill_panes: true });
        let mut saved = Vec::new();
        for commands in &panes {
            let (reply, done) = oneshot::channel();
            let command = if kill {
                pane::Command::Discard { reply }
            } else {
                pane::Command::Save { reply }
            };
            if commands.send(command).is_ok() {
                saved.push(done);
            }
        }
        let all = async {
            for done in saved {
                let _ = done.await;
            }
        };
        if tokio::time::timeout(SAVE_TIMEOUT, all).await.is_err() {
            tracing::warn!("not every pane was saved in time");
        }

        let (reason, order) = match stop {
            Stop::Upgrade(executable) => (
                Some(StopReason::Upgrade),
                Some(ToKeeper::Exec { executable }),
            ),
            Stop::Shutdown { .. } => (Some(StopReason::Shutdown), Some(ToKeeper::Stop)),
            Stop::Signal | Stop::KeeperGone => (None, None),
        };
        if let Some(reason) = reason {
            self.broadcast(&Event::Stopping(reason));
            tokio::time::sleep(FAREWELL).await;
        }
        if matches!(order, Some(ToKeeper::Stop)) {
            // The keeper still listens for the moment it takes to end. Who
            // connected now would be let in by a server that is leaving, so
            // the socket goes first: once a client sees its connection
            // close, the next one starts a new server.
            if let Err(error) = std::fs::remove_file(self.paths.socket()) {
                tracing::warn!(%error, "could not remove the socket");
            }
        }
        if let Some(order) = order {
            to_keeper(&order);
        }
    }
}

/// Sends a request to the keeper.
pub(crate) fn to_keeper(message: &ToKeeper) {
    if let Err(error) = wire::send(rustix::stdio::stdin(), message, None) {
        tracing::error!(%error, "could not reach the keeper");
    }
}

/// Runs the worker until it is told to stop or the keeper goes away.
pub(crate) fn run(paths: &Paths) -> io::Result<()> {
    let keeper = rustix::stdio::stdin();
    let mut listener = None;
    let mut adopted = HashMap::new();
    loop {
        match wire::recv::<ToWorker>(keeper)? {
            Some((ToWorker::Listener, Some(fd))) => listener = Some(fd),
            Some((ToWorker::Adopt { pane, pid, exit }, Some(master))) => {
                adopted.insert(pane, Adopted { master, pid, exit });
            }
            Some((ToWorker::Ready, _)) => break,
            Some(_) => {}
            None => return Err(io::Error::other("the keeper went away")),
        }
    }
    let listener = listener.ok_or_else(|| io::Error::other("the keeper sent no socket"))?;
    shell::install(&paths.shell())?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    tokio::task::LocalSet::new().block_on(&runtime, serve(paths.clone(), listener, adopted))
}

async fn serve(
    paths: Paths,
    listener: OwnedFd,
    adopted: HashMap<PaneId, Adopted>,
) -> io::Result<()> {
    let shared = Rc::new(Shared::new(paths));
    tracing::info!(
        pid = std::process::id(),
        adopted = adopted.len(),
        "worker running"
    );

    let (forward, mut from_keeper) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(Some(message)) = wire::recv::<ToWorker>(rustix::stdio::stdin()) {
            if forward.send(message).is_err() {
                break;
            }
        }
    });

    pane::restore_all(&shared, adopted);
    let patience = Rc::clone(&shared);
    tokio::task::spawn_local(async move {
        tokio::time::sleep(SETTLE_TIMEOUT).await;
        patience.settle(true);
    });

    let listener = std::os::unix::net::UnixListener::from(listener);
    listener.set_nonblocking(true)?;
    let listener = tokio::net::UnixListener::from_std(listener)?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;

    let stop = loop {
        tokio::select! {
            accepted = listener.accept(), if shared.unsettled.get() == 0 => match accepted {
                Ok((stream, _)) => {
                    tokio::task::spawn_local(client::serve(Rc::clone(&shared), stream));
                }
                Err(error) => tracing::warn!(%error, "could not accept a connection"),
            },
            message = from_keeper.recv() => match message {
                Some((message, fd)) => shared.keeper_said(message, fd),
                None => break Stop::KeeperGone,
            },
            _ = terminate.recv() => break Stop::Signal,
            _ = interrupt.recv() => break Stop::Signal,
            () = shared.wake.notified() => {
                if let Some(stop) = shared.stop.borrow_mut().take() {
                    break stop;
                }
            }
        }
    };
    shared.shut_down(stop).await;
    Ok(())
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}
