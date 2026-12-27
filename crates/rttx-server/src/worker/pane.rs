//! One pane: a terminal, the program on it, and whoever is looking.
//!
//! A pane is a task that owns its emulator. Everything that touches the pane
//! goes through its command queue, so the emulator has a single writer and
//! what a client sees is always one consistent screen.

use std::io;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::time::Duration;

use rttx_proto::ids::{ClientId, PaneId};
use rttx_proto::input::Input;
use rttx_proto::message::{
    ClientInfo, DetachReason, Error, Event, PaneInfo, PaneSpec, PaneStatus, SearchQuery,
};
use rttx_proto::screen::{Frame, Palette, Size};
use rttx_term::{Effect, Emulator, Options, Output};
use rustix::process::{Pid, Signal};
use rustix::termios::Winsize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::pipe;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::store::{Launch, Loaded, Meta, Record, Store, Unknown};
use super::{Adopted, Shared, now_ms, rerun, shell, to_keeper};
use crate::wire::{Exit, ToKeeper};

/// Least time between two frames sent to a client.
const FRAME_INTERVAL: Duration = Duration::from_millis(8);
/// How long a program must have written nothing before what it wrote is
/// shown. A program that changes the screen does so in steps, a line
/// erased and then written anew, with a moment between them; a frame from
/// between two steps shows what was never meant to be seen, and a row of
/// such frames flickers. Too short to be felt when typing.
const SETTLED_AFTER: Duration = Duration::from_millis(3);
/// The longest that a program which keeps writing holds a frame back.
const SETTLED_AT_LATEST: Duration = Duration::from_millis(16);
/// How often a pane looks whether it has something to save.
const HOUSEKEEPING: Duration = Duration::from_secs(5);
/// Longest time the terminal's state goes without a checkpoint.
const CHECKPOINT_EVERY: Duration = Duration::from_secs(30);
/// Output logged since the last checkpoint that makes the next one due.
const CHECKPOINT_AFTER: u64 = 4 * 1024 * 1024;
/// How long a program gets to end after being hung up on.
const KILL_AFTER: Duration = Duration::from_secs(2);
/// How long the death of a program by a signal is held back. At system
/// shutdown programs are signalled moments before the server is; a death in
/// that window belongs to the shutdown and the pane is restored afterwards.
const SIGNAL_GRACE: Duration = Duration::from_millis(1500);
/// How long a restored shell gets to show a prompt before the command to run
/// again is typed regardless.
const RERUN_AFTER: Duration = Duration::from_secs(3);
/// How long after its last output a program still counts as writing.
const QUIET_AFTER: Duration = Duration::from_secs(2);
/// How long after input output counts as its echo, and not as the program
/// being at work.
const ECHO: Duration = Duration::from_millis(200);
/// Brings a terminal back to a state a new program can start in, whatever
/// the previous one left behind.
const RESET: &str = "\x1b[?1049l\x1b7\x1b[?1000;1002;1003;1004;1006;2004l\x1b[?1l\x1b>\x1b[?25h\
                     \x1b[?7h\x1b[?6l\x1b[4l\x1b[r\x1b8\x1b[0m\x1b(B\x1b[<8u\x1b[0 q";

/// What can be asked of a pane.
pub(crate) enum Command {
    Input {
        client: ClientId,
        input: Input,
    },
    Ack {
        client: ClientId,
        seq: u64,
    },
    Attach {
        client: ClientInfo,
        size: Option<Size>,
        palette: Palette,
        takeover: bool,
        reply: oneshot::Sender<Result<PaneInfo, Error>>,
    },
    /// Without a reply slot: the client's connection is gone.
    Detach {
        client: ClientId,
        reply: Option<oneshot::Sender<Result<(), Error>>>,
    },
    Rename {
        name: Option<String>,
    },
    Respawn {
        reply: oneshot::Sender<Result<(), Error>>,
    },
    Close,
    CopySelection {
        client: ClientId,
        reply: oneshot::Sender<Result<Option<String>, Error>>,
    },
    Search {
        client: ClientId,
        query: Option<SearchQuery>,
        reply: oneshot::Sender<Result<bool, Error>>,
    },
    /// The keeper started the program, or could not.
    Spawned(Result<(OwnedFd, u32), String>),
    /// The keeper saw the program end.
    Exited(Exit),
    /// Write everything to disk: the worker is stopping.
    Save {
        reply: oneshot::Sender<()>,
    },
    /// End the program and delete the pane: the server is being shut down
    /// for good.
    Discard {
        reply: oneshot::Sender<()>,
    },
}

/// The program's terminal.
struct Pty {
    /// For everything but reading and writing.
    master: OwnedFd,
    reader: pipe::Receiver,
    writer: pipe::Sender,
    pid: u32,
    /// Cleared when the program has closed its side.
    open: bool,
}

/// The client the pane is attached to.
struct Holder {
    client: ClientInfo,
    /// The screen the client has, for sending only what changed.
    shown: Option<Frame>,
    seq: u64,
    /// The frame the client has not confirmed yet. No other is sent until
    /// it does, so a slow client gets fewer frames, never stale ones.
    awaiting: Option<u64>,
}

struct Pane {
    shared: Rc<Shared>,
    id: PaneId,
    commands: mpsc::UnboundedReceiver<Command>,
    emulator: Emulator,
    store: Store,
    meta: Meta,
    pty: Option<Pty>,
    /// Bytes on their way to the program.
    outgoing: Vec<u8>,
    holder: Option<Holder>,
    /// Something happened while nobody was looking.
    attention: bool,
    /// When the program stops counting as writing; `None` while it is quiet.
    quiet_at: Option<Instant>,
    /// Until when output is taken for the echo of input.
    echo_until: Instant,
    /// The screen may differ from what the holder has.
    dirty: bool,
    next_frame: Instant,
    /// When the program began to write what no frame has shown yet,
    /// without a pause since, and when it last wrote.
    written: Option<(Instant, Instant)>,
    /// The terminal changed since the last checkpoint.
    unsaved: bool,
    meta_unsaved: bool,
    last_checkpoint: Instant,
    housekeeping: Instant,
    /// Answers the request that created the pane.
    created: Option<oneshot::Sender<Result<PaneInfo, Error>>>,
    /// Restored, and waiting for its program to be started again. Not
    /// listed until then.
    settling: bool,
    /// The pane is being closed: when its program ends, it goes.
    closing: bool,
    kill_at: Option<Instant>,
    /// A death by signal that is not final yet.
    pending_exit: Option<(Exit, Instant)>,
    /// Command to type into the restored shell.
    rerun: Option<String>,
    rerun_at: Option<Instant>,
}

enum Flow {
    Continue,
    /// The pane is gone.
    Stop,
}

/// Creates a pane and starts its program. The receiver gets the pane's
/// description once the program runs.
pub(crate) fn create(
    shared: &Rc<Shared>,
    spec: PaneSpec,
) -> oneshot::Receiver<Result<PaneInfo, Error>> {
    let (reply, answer) = oneshot::channel();
    let id = PaneId::new();
    let size = spec.size.clamped();
    let cwd = spec
        .cwd
        .or_else(|| spec.like.and_then(|like| shared.info(like)?.cwd));
    let meta = Meta {
        id,
        name: spec.name,
        launch: Launch {
            command: spec.command,
            env: spec.env,
            cwd,
            unknown: Unknown::new(),
        },
        created_ms: now_ms(),
        size,
        status: PaneStatus::Running { pid: 0 },
        title: None,
        cwd: None,
        running: None,
        unknown: Unknown::new(),
    };
    match Store::create(&shared.paths.pane(id), &meta) {
        Ok(store) => {
            // A pane made from another starts with what that one ran.
            if let Some(like) = spec.like {
                shell::inherit_history(
                    (like, &shared.paths.pane(like)),
                    (id, &shared.paths.pane(id)),
                );
            }
            let emulator = Emulator::new(size, options(shared));
            let mut pane = Pane::new(shared, meta, emulator, store);
            pane.created = Some(reply);
            pane.spawn();
            tokio::task::spawn_local(pane.run());
        }
        Err(error) => {
            let _ = reply.send(Err(Error::Internal(error.to_string())));
        }
    }
    answer
}

/// Moves the directory of a pane that could not be read out of the way of
/// the one that takes its place. It is kept: it may be the work of a newer
/// build, or the evidence of a fault.
fn set_aside(dir: &std::path::Path) {
    if !dir.exists() {
        return;
    }
    let aside = dir.with_extension("unreadable");
    let _ = std::fs::remove_dir_all(&aside);
    if let Err(error) = std::fs::rename(dir, &aside) {
        tracing::warn!(%error, dir = %dir.display(), "could not set an unreadable pane aside");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Brings back every pane found on disk or still held by the keeper.
pub(crate) fn restore_all(
    shared: &Rc<Shared>,
    mut adopted: std::collections::HashMap<PaneId, Adopted>,
) {
    let saved = std::fs::read_dir(shared.paths.panes())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<PaneId>().ok());
    for id in saved {
        match Store::load(&shared.paths.pane(id)) {
            Ok(loaded) => restore(shared, loaded, adopted.remove(&id)),
            Err(error) => tracing::warn!(%error, pane = %id, "could not read a saved pane"),
        }
    }
    // Terminals without a readable directory: their programs still run.
    for (id, live) in adopted {
        let meta = Meta {
            id,
            name: None,
            launch: Launch::default(),
            created_ms: now_ms(),
            size: Size::new(80, 24),
            status: PaneStatus::Running { pid: live.pid },
            title: None,
            cwd: None,
            running: None,
            unknown: Unknown::new(),
        };
        let dir = shared.paths.pane(id);
        set_aside(&dir);
        match Store::create(&dir, &meta) {
            Ok(store) => {
                let loaded = Loaded {
                    meta,
                    checkpoint: None,
                    records: Vec::new(),
                    store,
                };
                restore(shared, loaded, Some(live));
            }
            Err(error) => tracing::error!(%error, pane = %id, "could not keep a running pane"),
        }
    }
}

fn restore(shared: &Rc<Shared>, loaded: Loaded, live: Option<Adopted>) {
    let Loaded {
        mut meta,
        checkpoint,
        records,
        store,
    } = loaded;
    let mut emulator = checkpoint.as_ref().map_or_else(
        || Emulator::new(meta.size, options(shared)),
        |checkpoint| Emulator::restore(checkpoint, options(shared)),
    );
    for record in records {
        let output = match record {
            Record::Output(bytes) => emulator.advance(&bytes),
            Record::Resize(size) => emulator.resize(size),
        };
        for effect in &output.effects {
            note(&mut meta, effect);
        }
    }
    meta.size = emulator.size();
    let was_running = matches!(meta.status, PaneStatus::Running { .. });

    let mut pane = Pane::new(shared, meta, emulator, store);
    pane.unsaved = true;
    match live {
        Some(live) => {
            pane.meta.status = PaneStatus::Running { pid: live.pid };
            match Pty::new(live.master, live.pid) {
                Ok(pty) => pane.pty = Some(pty),
                Err(error) => tracing::error!(%error, pane = %pane.id, "lost a terminal"),
            }
            pane.sync_size();
            if let Some(exit) = live.exit {
                // It ended while no worker was there to see it.
                let _ = pane.on_exit(exit);
            }
        }
        // The program is gone without having ended in our sight: the host
        // restarted. Start over where it was.
        None if was_running => {
            let interrupted = pane.meta.running.take();
            pane.rerun =
                interrupted.and_then(|line| rerun::command(&shared.config().rerun_rules, &line));
            pane.settling = true;
            shared.unsettle();
            pane.revive("restored after a restart");
        }
        None => {}
    }
    pane.publish();
    tokio::task::spawn_local(pane.run());
}

fn options(shared: &Shared) -> Options {
    Options {
        scrollback_lines: usize::try_from(shared.config().scrollback_lines).unwrap_or(usize::MAX),
        ..Options::default()
    }
}

/// Records what an effect says about the pane. Returns whether it did.
fn note(meta: &mut Meta, effect: &Effect) -> bool {
    let (slot, value) = match effect {
        Effect::Title(title) => (&mut meta.title, title.clone()),
        Effect::Cwd(cwd) => (&mut meta.cwd, Some(cwd.clone())),
        Effect::CommandStarted(line) => (&mut meta.running, line.clone()),
        Effect::CommandFinished(_) => (&mut meta.running, None),
        _ => return false,
    };
    let changed = *slot != value;
    *slot = value;
    changed
}

impl Pty {
    fn new(master: OwnedFd, pid: u32) -> io::Result<Self> {
        rustix::io::ioctl_fionbio(&master, true)?;
        // A terminal is no pipe, but it is read and written like one.
        let reader = pipe::Receiver::from_owned_fd_unchecked(master.try_clone()?)?;
        let writer = pipe::Sender::from_owned_fd_unchecked(master.try_clone()?)?;
        Ok(Self {
            master,
            reader,
            writer,
            pid,
            open: true,
        })
    }

    /// The two halves, while the program has the terminal open.
    fn halves(pty: Option<&mut Self>) -> (Option<&mut pipe::Receiver>, Option<&mut pipe::Sender>) {
        match pty.filter(|pty| pty.open) {
            Some(pty) => (Some(&mut pty.reader), Some(&mut pty.writer)),
            None => (None, None),
        }
    }

    /// Waits until the program has written something and reads it.
    async fn read(reader: Option<&mut pipe::Receiver>, buffer: &mut [u8]) -> io::Result<usize> {
        match reader {
            Some(reader) => reader.read(buffer).await,
            None => std::future::pending().await,
        }
    }

    /// Waits until the program can take input and writes some.
    async fn write(writer: Option<&mut pipe::Sender>, bytes: &[u8]) -> io::Result<usize> {
        match writer.filter(|_| !bytes.is_empty()) {
            Some(writer) => writer.write(bytes).await,
            None => std::future::pending().await,
        }
    }

    fn signal(&self, signal: Signal) {
        if let Some(pid) = i32::try_from(self.pid).ok().and_then(Pid::from_raw) {
            // The program leads its own process group.
            let _ = rustix::process::kill_process_group(pid, signal);
        }
    }
}

impl Pane {
    fn new(shared: &Rc<Shared>, meta: Meta, emulator: Emulator, store: Store) -> Self {
        let (sender, commands) = mpsc::unbounded_channel();
        shared.enroll(meta.id, sender);
        let now = Instant::now();
        Self {
            shared: Rc::clone(shared),
            id: meta.id,
            commands,
            emulator,
            store,
            meta,
            pty: None,
            outgoing: Vec::new(),
            holder: None,
            attention: false,
            quiet_at: None,
            echo_until: now,
            dirty: false,
            next_frame: now,
            written: None,
            unsaved: false,
            meta_unsaved: false,
            last_checkpoint: now,
            housekeeping: now + HOUSEKEEPING,
            created: None,
            settling: false,
            closing: false,
            kill_at: None,
            pending_exit: None,
            rerun: None,
            rerun_at: None,
        }
    }

    async fn run(mut self) {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let deadline = self.deadline();
            let (reader, writer) = Pty::halves(self.pty.as_mut());
            let flow = tokio::select! {
                // In this order. A pane that was kept waiting may find
                // both more output and the time for a frame: the output
                // is taken in first, so that the frame is not one from
                // the middle of what the program wrote.
                biased;
                command = self.commands.recv() => match command {
                    Some(command) => self.handle(command),
                    None => Flow::Stop,
                },
                read = Pty::read(reader, &mut buffer) => {
                    match read {
                        Ok(count) if count > 0 => self.on_output(&buffer[..count]),
                        // The program closed the terminal. The keeper will
                        // say how it ended.
                        _ => self.pty.iter_mut().for_each(|pty| pty.open = false),
                    }
                    Flow::Continue
                }
                written = Pty::write(writer, &self.outgoing) => {
                    match written {
                        Ok(count) => drop(self.outgoing.drain(..count)),
                        Err(_) => self.outgoing.clear(),
                    }
                    Flow::Continue
                }
                () = tokio::time::sleep_until(deadline) => self.on_time(),
            };
            if matches!(flow, Flow::Stop) {
                break;
            }
            // A program that never stops writing must not keep what is
            // due from being done.
            if self.deadline() <= Instant::now() && matches!(self.on_time(), Flow::Stop) {
                break;
            }
        }
        self.shared.retire(self.id);
        if let Err(error) = self.store.remove() {
            tracing::warn!(%error, pane = %self.id, "could not delete a pane's files");
        }
        shell::forget_history(self.id);
    }

    /// The next moment something is due.
    fn deadline(&self) -> Instant {
        let frame = self.frame_due();
        let sync = self
            .emulator
            .synchronized_update_deadline()
            .map(Instant::from_std);
        let exit = self.pending_exit.map(|(_, at)| at);
        [
            frame,
            sync,
            exit,
            self.kill_at,
            self.rerun_at,
            self.quiet_at,
        ]
        .into_iter()
        .flatten()
        .fold(self.housekeeping, Instant::min)
    }

    fn on_time(&mut self) -> Flow {
        let now = Instant::now();
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if due(self
            .emulator
            .synchronized_update_deadline()
            .map(Instant::from_std))
        {
            let output = self.emulator.end_synchronized_update();
            self.absorb(output);
        }
        if due(self.kill_at) {
            self.kill_at = None;
            self.pty.iter().for_each(|pty| pty.signal(Signal::KILL));
        }
        if due(self.rerun_at) {
            self.type_rerun();
        }
        if due(self.quiet_at) {
            self.quiet_at = None;
            self.publish();
        }
        if let Some((exit, _)) = self.pending_exit.filter(|(_, at)| *at <= now) {
            self.pending_exit = None;
            if matches!(self.finish(exit), Flow::Stop) {
                return Flow::Stop;
            }
        }
        if self.housekeeping <= now {
            self.housekeeping = now + HOUSEKEEPING;
            let checkpoint_due = self.last_checkpoint.elapsed() >= CHECKPOINT_EVERY
                || self.store.log_len() >= CHECKPOINT_AFTER;
            self.save(checkpoint_due);
        }
        if self.frame_due().is_some_and(|at| at <= now) {
            self.send_frame();
        }
        Flow::Continue
    }

    /// When the next frame is to be sent, if there is one to send and the
    /// client is ready for it: not sooner than a frame after the last one,
    /// and not while the program is in the middle of writing.
    fn frame_due(&self) -> Option<Instant> {
        let ready = self
            .holder
            .as_ref()
            .is_some_and(|holder| holder.awaiting.is_none());
        if !self.dirty || !ready {
            return None;
        }
        let settled = self
            .written
            .map(|(first, last)| (last + SETTLED_AFTER).min(first + SETTLED_AT_LATEST));
        Some(settled.map_or(self.next_frame, |settled| settled.max(self.next_frame)))
    }

    fn handle(&mut self, command: Command) -> Flow {
        match command {
            Command::Input { client, input } => {
                if self.held_by(client) {
                    self.on_input(&input);
                }
            }
            Command::Ack { client, seq } => {
                if let Some(holder) = self.holder.as_mut().filter(|h| h.client.id == client)
                    && holder.awaiting.is_some_and(|awaited| seq >= awaited)
                {
                    holder.awaiting = None;
                }
            }
            Command::Attach {
                client,
                size,
                palette,
                takeover,
                reply,
            } => {
                let _ = reply.send(self.attach(client, size, palette, takeover));
            }
            Command::Detach { client, reply } => {
                let held = self.held_by(client);
                if held {
                    self.holder = None;
                    self.publish();
                }
                if let Some(reply) = reply {
                    let _ = reply.send(if held {
                        Ok(())
                    } else {
                        Err(Error::NotAttached)
                    });
                }
            }
            Command::Rename { name } => {
                self.meta.name = name.filter(|name| !name.trim().is_empty());
                self.meta_unsaved = true;
                self.publish();
            }
            Command::Respawn { reply } => {
                let result = if self.pty.is_some() || self.pending_exit.is_some() {
                    Err(Error::Invalid("the program is still running".to_owned()))
                } else {
                    self.revive("started again");
                    Ok(())
                };
                let _ = reply.send(result);
            }
            Command::Close => return self.close(),
            Command::CopySelection { client, reply } => {
                let text = self.guard(client).map(|()| self.emulator.selection_text());
                let _ = reply.send(text);
            }
            Command::Search {
                client,
                query,
                reply,
            } => {
                let found = self.guard(client).and_then(|()| {
                    self.emulator
                        .search(query.as_ref())
                        .map_err(|error| Error::Invalid(error.to_string()))
                });
                self.dirty = true;
                let _ = reply.send(found);
            }
            Command::Spawned(result) => return self.on_spawned(result),
            Command::Exited(exit) => return self.on_exit(exit),
            Command::Save { reply } => {
                self.save(true);
                let _ = reply.send(());
            }
            Command::Discard { reply } => {
                self.pty.iter().for_each(|pty| pty.signal(Signal::HUP));
                self.detach(DetachReason::Closed);
                to_keeper(&ToKeeper::Forget { pane: self.id });
                let _ = reply.send(());
                return Flow::Stop;
            }
        }
        Flow::Continue
    }

    // The program.

    fn spawn(&self) {
        let env = std::env::vars_os().filter_map(|(name, value)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        });
        let request = shell::request(
            self.id,
            &self.meta.launch,
            self.meta.cwd.as_deref(),
            self.meta.size,
            &self.shared.paths.shell(),
            &shell::history_file(&self.shared.paths.pane(self.id)),
            env,
        );
        to_keeper(&ToKeeper::Spawn(request));
    }

    fn on_spawned(&mut self, result: Result<(OwnedFd, u32), String>) -> Flow {
        let created = self.created.take();
        if std::mem::take(&mut self.settling) {
            self.shared.settle(false);
        }
        let started = result
            .and_then(|(master, pid)| Pty::new(master, pid).map_err(|error| error.to_string()));
        let pty = match started {
            Ok(pty) => pty,
            Err(message) => {
                if let Some(reply) = created {
                    // Nobody has seen this pane yet; it never existed.
                    let _ = reply.send(Err(Error::Spawn(message)));
                    return Flow::Stop;
                }
                self.say(&format!("could not start: {message}"));
                self.meta.status = PaneStatus::Failed(message);
                self.meta_unsaved = true;
                self.publish();
                return Flow::Continue;
            }
        };
        self.meta.status = PaneStatus::Running { pid: pty.pid };
        self.pty = Some(pty);
        if self.rerun.is_some() {
            self.rerun_at = Some(Instant::now() + RERUN_AFTER);
        }
        self.meta_unsaved = true;
        self.publish();
        if let Some(reply) = created {
            let _ = reply.send(Ok(self.info()));
        }
        Flow::Continue
    }

    fn on_output(&mut self, bytes: &[u8]) {
        if let Err(error) = self.store.output(bytes) {
            tracing::warn!(%error, pane = %self.id, "could not log output");
        }
        let output = self.emulator.advance(bytes);
        self.absorb(output);
        let now = Instant::now();
        // After a pause the program starts on something new, however
        // long ago it wrote what the client has yet to be shown.
        let first = self
            .written
            .filter(|(_, last)| now < *last + SETTLED_AFTER)
            .map_or(now, |(first, _)| first);
        self.written = Some((first, now));
        self.note_writing();
    }

    /// Keeps track of whether the program is writing, and tells clients
    /// when that changes.
    fn note_writing(&mut self) {
        let now = Instant::now();
        let was_quiet = self.quiet_at.is_none();
        if was_quiet && now < self.echo_until {
            return;
        }
        self.quiet_at = Some(now + QUIET_AFTER);
        if was_quiet {
            self.publish();
        }
    }

    /// Acts on what the emulator reports after taking in output.
    fn absorb(&mut self, output: Output) {
        self.outgoing.extend_from_slice(&output.reply);
        self.dirty = true;
        self.unsaved = true;
        let mut changed = false;
        for effect in output.effects {
            changed |= note(&mut self.meta, &effect);
            match effect {
                Effect::Bell => self.alert(Event::Bell(self.id)),
                Effect::Notification { title, body } => {
                    self.alert(Event::Notification {
                        pane: self.id,
                        title,
                        body,
                    });
                }
                Effect::Clipboard(text) => {
                    if let Some(holder) = &self.holder {
                        let event = Event::Clipboard {
                            pane: self.id,
                            text,
                        };
                        self.shared.event(holder.client.id, event);
                    }
                }
                Effect::PromptStarted => self.type_rerun(),
                Effect::CommandStarted(Some(line)) => {
                    let _ = self.store.command(&line, now_ms());
                }
                _ => {}
            }
        }
        if changed {
            // Written at once: after a crash this is what tells which
            // command to run again.
            self.meta_unsaved = true;
            self.save(false);
            self.publish();
        }
    }

    /// Passes an event to the holder, or flags the pane when there is none.
    fn alert(&mut self, event: Event) {
        match &self.holder {
            Some(holder) => self.shared.event(holder.client.id, event),
            None if !self.attention => {
                self.attention = true;
                self.publish();
            }
            None => {}
        }
    }

    fn type_rerun(&mut self) {
        self.rerun_at = None;
        if let Some(command) = self.rerun.take() {
            self.outgoing.extend_from_slice(command.as_bytes());
            self.outgoing.push(b'\r');
        }
    }

    fn on_exit(&mut self, exit: Exit) -> Flow {
        if self.shared.stopping() {
            return Flow::Continue;
        }
        if let Some(pty) = self.pty.take() {
            // Take in what the program wrote last.
            let mut buffer = vec![0; 64 * 1024];
            while let Ok(count @ 1..) = rustix::io::read(&pty.master, &mut buffer) {
                self.on_output(&buffer[..count]);
            }
        }
        self.outgoing.clear();
        self.kill_at = None;
        self.rerun = None;
        self.rerun_at = None;
        let hung_up = [Signal::HUP, Signal::TERM]
            .iter()
            .any(|signal| exit.signal == Some(signal.as_raw()));
        if hung_up && !self.closing {
            self.pending_exit = Some((exit, Instant::now() + SIGNAL_GRACE));
            return Flow::Continue;
        }
        self.finish(exit)
    }

    /// The program has ended for good.
    fn finish(&mut self, exit: Exit) -> Flow {
        to_keeper(&ToKeeper::Forget { pane: self.id });
        if self.closing || exit.code == Some(0) {
            self.detach(DetachReason::Closed);
            return Flow::Stop;
        }
        // Something went wrong: keep what it showed until the user has seen it.
        let reason = match (exit.code, exit.signal) {
            (Some(code), _) => format!("exited with code {code}"),
            (None, Some(signal)) => format!("ended by signal {signal}"),
            (None, None) => "ended".to_owned(),
        };
        self.say(&reason);
        self.meta.status = PaneStatus::Exited {
            code: exit.code,
            signal: exit.signal,
        };
        self.meta.running = None;
        self.meta_unsaved = true;
        if self.holder.is_none() {
            self.attention = true;
        }
        self.save(true);
        self.publish();
        Flow::Continue
    }

    fn close(&mut self) -> Flow {
        let Some(pty) = &self.pty else {
            to_keeper(&ToKeeper::Forget { pane: self.id });
            self.detach(DetachReason::Closed);
            return Flow::Stop;
        };
        self.closing = true;
        pty.signal(Signal::HUP);
        self.kill_at = Some(Instant::now() + KILL_AFTER);
        Flow::Continue
    }

    /// Starts the program again on a terminal that keeps its history.
    fn revive(&mut self, why: &str) {
        self.pending_exit = None;
        self.closing = false;
        self.say(why);
        self.spawn();
    }

    /// Writes a line of the server's own into the terminal.
    fn say(&mut self, text: &str) {
        let line = format!("{RESET}\r\n\x1b[2m── {text} ──\x1b[0m\r\n");
        self.on_output(line.as_bytes());
    }

    // The client.

    fn held_by(&self, client: ClientId) -> bool {
        self.holder
            .as_ref()
            .is_some_and(|holder| holder.client.id == client)
    }

    fn guard(&self, client: ClientId) -> Result<(), Error> {
        if self.held_by(client) {
            Ok(())
        } else {
            Err(Error::NotAttached)
        }
    }

    fn attach(
        &mut self,
        client: ClientInfo,
        size: Option<Size>,
        palette: Palette,
        takeover: bool,
    ) -> Result<PaneInfo, Error> {
        if let Some(holder) = &self.holder
            && holder.client.id != client.id
        {
            if !takeover {
                return Err(Error::Held(holder.client.clone()));
            }
            self.detach(DetachReason::TakenOver(client.clone()));
        }
        self.holder = Some(Holder {
            client,
            shown: None,
            seq: 0,
            awaiting: None,
        });
        self.attention = false;
        self.emulator.set_palette(palette);
        // A client that does not know yet how large it shows the pane
        // leaves it as it is: resizing twice would reflow the text twice.
        if let Some(size) = size {
            self.resize(size);
        }
        self.dirty = true;
        self.publish();
        Ok(self.info())
    }

    /// Lets go of the holder, telling it why.
    fn detach(&mut self, reason: DetachReason) {
        if let Some(holder) = self.holder.take() {
            let event = Event::Detached {
                pane: self.id,
                reason: Some(reason),
            };
            self.shared.event(holder.client.id, event);
        }
    }

    fn on_input(&mut self, input: &Input) {
        if let Input::Resize(size) = input {
            self.resize(*size);
            return;
        }
        self.echo_until = Instant::now() + ECHO;
        let bytes = self.emulator.input(input);
        if self.pty.is_some() {
            self.outgoing.extend_from_slice(&bytes);
        }
        self.dirty = true;
    }

    fn resize(&mut self, size: Size) {
        let size = size.clamped();
        if size == self.meta.size {
            return;
        }
        if let Err(error) = self.store.resize(size) {
            tracing::warn!(%error, pane = %self.id, "could not log a resize");
        }
        let output = self.emulator.resize(size);
        self.absorb(output);
        self.meta.size = self.emulator.size();
        self.meta_unsaved = true;
        self.sync_size();
    }

    /// Makes the terminal the program sees as large as the emulator.
    fn sync_size(&self) {
        let Some(pty) = &self.pty else { return };
        let size = self.meta.size;
        let winsize = Winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.cols.saturating_mul(size.cell_width),
            ws_ypixel: size.rows.saturating_mul(size.cell_height),
        };
        if let Err(error) = rustix::termios::tcsetwinsize(&pty.master, winsize) {
            tracing::warn!(%error, pane = %self.id, "could not resize the terminal");
        }
    }

    fn send_frame(&mut self) {
        let Some(holder) = self
            .holder
            .as_mut()
            .filter(|holder| holder.awaiting.is_none())
        else {
            return;
        };
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.written = None;
        let frame = self.emulator.frame();
        if holder.shown.as_ref() == Some(&frame) {
            return;
        }
        holder.seq += 1;
        let update = Frame::diff(holder.shown.as_ref(), &frame, holder.seq);
        holder.shown = Some(frame);
        holder.awaiting = Some(holder.seq);
        self.next_frame = Instant::now() + FRAME_INTERVAL;
        let event = Event::Frame {
            pane: self.id,
            update,
        };
        self.shared.event(holder.client.id, event);
    }

    // Bookkeeping.

    fn info(&self) -> PaneInfo {
        PaneInfo {
            id: self.id,
            name: self.meta.name.clone(),
            title: self.meta.title.clone().unwrap_or_default(),
            cwd: self.meta.cwd.clone(),
            command: self.meta.running.clone(),
            status: Some(self.meta.status.clone()),
            size: self.meta.size,
            holder: self.holder.as_ref().map(|holder| holder.client.clone()),
            created_ms: self.meta.created_ms,
            attention: self.attention,
            busy: self.quiet_at.is_some(),
        }
    }

    fn publish(&self) {
        // A pane whose program has not started is not shown to anyone.
        if self.created.is_none() && !self.settling {
            self.shared.publish(self.info());
        }
    }

    /// Writes what changed to disk; the terminal only if `checkpoint`.
    fn save(&mut self, checkpoint: bool) {
        if checkpoint && self.unsaved {
            let (checkpoint, output) = self.emulator.checkpoint();
            self.absorb(output);
            match self.store.checkpoint(&checkpoint) {
                Ok(()) => self.unsaved = false,
                Err(error) => tracing::warn!(%error, pane = %self.id, "could not checkpoint"),
            }
            self.last_checkpoint = Instant::now();
        }
        if self.meta_unsaved {
            match self.store.save_meta(&self.meta) {
                Ok(()) => self.meta_unsaved = false,
                Err(error) => tracing::warn!(%error, pane = %self.id, "could not save a pane"),
            }
        }
    }
}
