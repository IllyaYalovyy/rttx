//! The keeper: the process that owns the terminals.
//!
//! A pane's program lives as long as someone holds its terminal open. The
//! keeper does only that, so that it has no reason to fail: it starts
//! programs, holds their terminals, notes how they end, and runs a worker
//! that does everything else. When the worker dies the keeper starts another
//! and hands it the same terminals; the programs notice nothing.
//!
//! To upgrade, the keeper replaces itself with the new executable without
//! ending the process, passing its terminals along through a socket that the
//! new executable finds on its standard input.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rttx_proto::ids::PaneId;
use rustix::fs::FlockOperation;
use rustix::process::{Pid, WaitOptions};

use crate::paths::Paths;
use crate::wire::{self, Exit, SpawnRequest, ToKeeper, ToWorker};

/// A worker that lived at least this long did not fail to start.
const HEALTHY: Duration = Duration::from_secs(5);
/// Longest pause between attempts to start a worker.
const MAX_PAUSE: Duration = Duration::from_secs(5);

/// A terminal and the program on it.
struct Kept {
    master: OwnedFd,
    pid: u32,
    exit: Option<Exit>,
}

/// What to do when the worker is gone.
enum Next {
    /// It died: start another.
    Restart,
    /// It asked to be replaced by another build.
    Exec(PathBuf),
    /// It asked the server to stop.
    Stop,
}

struct Keeper {
    listener: OwnedFd,
    executable: PathBuf,
    panes: Mutex<HashMap<PaneId, Kept>>,
    /// Our end of the socket to the worker, once it knows every terminal.
    /// Locked after `panes`, never before.
    worker: Mutex<Option<Arc<OwnedFd>>>,
}

/// Runs the keeper until the server is stopped.
pub(crate) fn run(paths: &Paths, resume: bool) -> io::Result<()> {
    // Leave the session of whoever started us, so that its end is not ours.
    // Fails when we already lead a session, which is just as good.
    let _ = rustix::process::setsid();
    paths.create()?;
    let keeper = if resume {
        Keeper::resume()?
    } else {
        Keeper::start(paths)?
    };
    tracing::info!(pid = std::process::id(), resume, "keeper running");
    keeper.serve();
    Ok(())
}

impl Keeper {
    fn start(paths: &Paths) -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            listener: bind(paths)?,
            executable: PathBuf::from("/proc/self/exe"),
            panes: Mutex::default(),
            worker: Mutex::default(),
        }))
    }

    /// Takes over from the keeper this process was a moment ago.
    fn resume() -> io::Result<Arc<Self>> {
        let handoff = rustix::stdio::stdin();
        let mut listener = None;
        let mut panes = HashMap::new();
        while let Some((message, fd)) = wire::recv::<ToWorker>(handoff)? {
            match (message, fd) {
                (ToWorker::Listener, Some(fd)) => listener = Some(fd),
                (ToWorker::Adopt { pane, pid, exit }, Some(master)) => {
                    panes.insert(pane, Kept { master, pid, exit });
                }
                (ToWorker::Ready, _) => break,
                _ => {}
            }
        }
        rustix::stdio::dup2_stdin(std::fs::File::open("/dev/null")?)?;

        let running: Vec<_> = panes
            .iter()
            .filter(|(_, kept)| kept.exit.is_none())
            .map(|(pane, kept)| (*pane, kept.pid))
            .collect();
        let keeper = Arc::new(Self {
            listener: listener.ok_or_else(|| io::Error::other("no listener was handed over"))?,
            executable: PathBuf::from("/proc/self/exe"),
            panes: Mutex::new(panes),
            worker: Mutex::default(),
        });
        for (pane, pid) in running {
            keeper.watch(pane, pid);
        }
        Ok(keeper)
    }

    /// Runs workers, one after another, until one asks the server to stop.
    fn serve(self: &Arc<Self>) {
        let mut quick_failures = 0_u32;
        loop {
            let started = Instant::now();
            let next = match self.run_worker() {
                Ok(next) => next,
                Err(error) => {
                    tracing::error!(%error, "could not run a worker");
                    Next::Restart
                }
            };
            match next {
                Next::Stop => return,
                Next::Exec(executable) => {
                    // Returns only if the new executable could not be started.
                    let error = self.exec(&executable);
                    tracing::error!(%error, ?executable, "upgrade failed; staying");
                }
                Next::Restart if started.elapsed() < HEALTHY => {
                    quick_failures += 1;
                    let pause = Duration::from_millis(100) * 2_u32.saturating_pow(quick_failures);
                    std::thread::sleep(pause.min(MAX_PAUSE));
                }
                Next::Restart => quick_failures = 0,
            }
        }
    }

    fn run_worker(self: &Arc<Self>) -> io::Result<Next> {
        let (ours, theirs) = wire::pair()?;
        let ours = Arc::new(ours);
        let mut worker = Command::new(&self.executable)
            .arg("worker")
            .stdin(Stdio::from(theirs))
            .stdout(Stdio::null())
            .spawn()?;
        tracing::info!(pid = worker.id(), "worker started");

        let next = match self.introduce(&ours) {
            Ok(()) => self.listen(&ours),
            Err(error) => {
                tracing::error!(%error, "worker did not take the terminals");
                Next::Restart
            }
        };
        *lock(&self.worker) = None;
        // The socket closed, so the worker is gone or broken.
        let _ = worker.kill();
        let status = worker.wait()?;
        tracing::info!(%status, "worker ended");
        Ok(next)
    }

    /// Tells a new worker about the socket and every terminal.
    fn introduce(&self, worker: &Arc<OwnedFd>) -> io::Result<()> {
        let panes = lock(&self.panes);
        announce(worker, &self.listener, &panes)?;
        // From here on the worker hears about exits as they happen. Holding
        // `panes` until now keeps an exit from being told before its pane.
        *lock(&self.worker) = Some(Arc::clone(worker));
        Ok(())
    }

    /// Serves the worker's requests until it is gone.
    fn listen(self: &Arc<Self>, worker: &Arc<OwnedFd>) -> Next {
        let mut next = Next::Restart;
        loop {
            match wire::recv::<ToKeeper>(&**worker) {
                Ok(Some((ToKeeper::Spawn(request), _))) => self.spawn(request, worker),
                Ok(Some((ToKeeper::Forget { pane }, _))) => {
                    lock(&self.panes).remove(&pane);
                }
                Ok(Some((ToKeeper::Exec { executable }, _))) => next = Next::Exec(executable),
                Ok(Some((ToKeeper::Stop, _))) => next = Next::Stop,
                Ok(None) => return next,
                Err(error) => {
                    tracing::error!(%error, "lost the worker");
                    return next;
                }
            }
        }
    }

    fn spawn(self: &Arc<Self>, request: SpawnRequest, worker: &OwnedFd) {
        let pane = request.pane;
        let sent = match start(request) {
            Ok((master, pid)) => {
                let mut panes = lock(&self.panes);
                let sent = wire::send(
                    worker,
                    &ToWorker::Spawned { pane, pid },
                    Some(master.as_fd()),
                );
                panes.insert(
                    pane,
                    Kept {
                        master,
                        pid,
                        exit: None,
                    },
                );
                drop(panes);
                self.watch(pane, pid);
                sent
            }
            Err(message) => wire::send(worker, &ToWorker::SpawnFailed { pane, message }, None),
        };
        if let Err(error) = sent {
            tracing::error!(%error, %pane, "could not answer a spawn request");
        }
    }

    /// Waits for a program to end, on a thread of its own.
    fn watch(self: &Arc<Self>, pane: PaneId, pid: u32) {
        let keeper = Arc::clone(self);
        std::thread::spawn(move || {
            let exit = wait(pid);
            let mut panes = lock(&keeper.panes);
            let Some(kept) = panes.get_mut(&pane) else {
                return;
            };
            kept.exit = Some(exit);
            if let Some(worker) = &*lock(&keeper.worker) {
                let _ = wire::send(&**worker, &ToWorker::Exited { pane, exit }, None);
            }
        });
    }

    /// Becomes `executable`, keeping the process and with it the programs.
    fn exec(&self, executable: &Path) -> io::Error {
        let handoff = || {
            let (sender, receiver) = wire::pair()?;
            // Nobody reads yet: if the terminals do not fit in the socket's
            // buffer, fail instead of waiting forever.
            rustix::io::ioctl_fionbio(&sender, true)?;
            announce(&sender, &self.listener, &lock(&self.panes))?;
            rustix::stdio::dup2_stdin(&receiver)?;
            io::Result::Ok(())
        };
        match handoff() {
            Ok(()) => Command::new(executable).args(["keeper", "--resume"]).exec(),
            Err(error) => error,
        }
    }
}

/// Sends the listening socket and every terminal to a new owner.
fn announce(to: &OwnedFd, listener: &OwnedFd, panes: &HashMap<PaneId, Kept>) -> io::Result<()> {
    wire::send(to, &ToWorker::Listener, Some(listener.as_fd()))?;
    for (pane, kept) in panes {
        let adopt = ToWorker::Adopt {
            pane: *pane,
            pid: kept.pid,
            exit: kept.exit,
        };
        wire::send(to, &adopt, Some(kept.master.as_fd()))?;
    }
    wire::send(to, &ToWorker::Ready, None)
}

/// Starts a program on a new terminal.
fn start(request: SpawnRequest) -> Result<(OwnedFd, u32), String> {
    let text = |error: pty_process::Error| error.to_string();
    let (pty, pts) = pty_process::blocking::open().map_err(text)?;
    pty.resize(pty_process::Size::new(request.rows, request.cols))
        .map_err(text)?;
    let mut command = pty_process::blocking::Command::new(&request.program)
        .args(&request.args)
        .env_clear()
        .envs(request.env);
    if let Some(cwd) = request.cwd.filter(|cwd| cwd.is_dir()) {
        command = command.current_dir(cwd);
    }
    let child = command.spawn(pts).map_err(text)?;
    Ok((pty.into(), child.id()))
}

/// Blocks until the program ends.
fn wait(pid: u32) -> Exit {
    let unknown = Exit {
        code: None,
        signal: None,
    };
    let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return unknown;
    };
    loop {
        match rustix::process::waitpid(Some(pid), WaitOptions::empty()) {
            Ok(Some((_, status))) if status.exited() || status.signaled() => {
                return Exit {
                    code: status.exit_status(),
                    signal: status.terminating_signal(),
                };
            }
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            // Not ours to wait for: an earlier keeper already collected it.
            Err(_) => return unknown,
        }
    }
}

/// Creates the socket clients connect to. Fails if a server already has it.
fn bind(paths: &Paths) -> io::Result<OwnedFd> {
    // Two servers starting at once must not both decide the socket is stale.
    let guard = std::fs::File::create(paths.runtime.join("start.lock"))?;
    rustix::fs::flock(&guard, FlockOperation::LockExclusive)?;

    let socket = paths.socket();
    if UnixStream::connect(&socket).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "a server is already running",
        ));
    }
    match std::fs::remove_file(&socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    Ok(UnixListener::bind(&socket)?.into())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
