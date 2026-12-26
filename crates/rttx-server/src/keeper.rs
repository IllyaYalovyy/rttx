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
        Keeper::resume(paths)?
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
    fn resume(paths: &Paths) -> io::Result<Arc<Self>> {
        let (listener, panes) = take_over(rustix::stdio::stdin());
        rustix::stdio::dup2_stdin(std::fs::File::open("/dev/null")?)?;
        // Without the socket nobody could reach the terminals that were
        // taken over: open it anew.
        let listener = match listener {
            Some(listener) => listener,
            None => bind(paths)?,
        };

        let running: Vec<_> = panes
            .iter()
            .filter(|(_, kept)| kept.exit.is_none())
            .map(|(pane, kept)| (*pane, kept.pid))
            .collect();
        let keeper = Arc::new(Self {
            listener,
            executable: PathBuf::from("/proc/self/exe"),
            panes: Mutex::new(panes),
            worker: Mutex::default(),
        });
        // The programs of terminals that could not be taken over end now
        // that nobody holds their terminals. Nobody else waits for them.
        let known: Vec<u32> = lock(&keeper.panes).values().map(|kept| kept.pid).collect();
        for pid in children(std::process::id()) {
            if !known.contains(&pid) {
                tracing::warn!(pid, "waiting for a program that was not handed over");
                std::thread::spawn(move || wait(pid));
            }
        }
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

/// Reads what the keeper before this one handed over: the socket clients
/// connect to, and the terminals.
///
/// That keeper was another build, and this is the one moment at which
/// everything it held can be lost. So whatever can be made out is taken.
/// The socket always comes first, and its descriptor is taken as that even
/// if what is said about it cannot be read. A terminal about which nothing
/// can be read is let go, which ends its program; its pane comes back
/// from what is on disk, as after a reboot. The others are kept.
fn take_over(handoff: impl AsFd) -> (Option<OwnedFd>, HashMap<PaneId, Kept>) {
    let mut listener = None;
    let mut panes = HashMap::new();
    let mut first = true;
    loop {
        let packet = match wire::recv_packet::<ToWorker>(&handoff) {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) => {
                tracing::error!(%error, "the hand-over ended early");
                break;
            }
        };
        match (packet.message, packet.fd) {
            (Ok(Some(ToWorker::Adopt { pane, pid, exit })), Some(master)) => {
                panes.insert(pane, Kept { master, pid, exit });
            }
            (Ok(Some(ToWorker::Ready)), _) => break,
            (Ok(Some(ToWorker::Listener)), Some(fd)) => listener = Some(fd),
            (Ok(Some(_)), _) => {}
            (unread, fd) => {
                let why = unread.err().map(|error| error.to_string());
                if first && fd.is_some() {
                    tracing::warn!(why, "took the first descriptor handed over for the socket");
                    listener = fd;
                } else {
                    tracing::warn!(
                        why,
                        terminal = fd.is_some(),
                        "could not read what was handed over"
                    );
                }
            }
        }
        first = false;
    }
    (listener, panes)
}

/// Sends the listening socket and every terminal to a new owner.
///
/// The socket goes first, always: a keeper that cannot read what an older
/// one says still finds it there (see [`take_over`]).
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
    let directory = directory(request.cwd, &request.env);
    let mut command = pty_process::blocking::Command::new(&request.program)
        .args(&request.args)
        .env_clear()
        .envs(request.env);
    if let Some(directory) = directory {
        command = command.current_dir(directory);
    }
    let child = command.spawn(pts).map_err(text)?;
    Ok((pty.into(), child.id()))
}

/// Where a program starts: in the directory asked for, or, where that is
/// gone, at home rather than wherever the server happened to be started.
fn directory(asked: Option<PathBuf>, env: &[(String, String)]) -> Option<PathBuf> {
    let home = env
        .iter()
        .find(|(name, _)| name == "HOME")
        .map(|(_, home)| PathBuf::from(home));
    asked.into_iter().chain(home).find(|path| path.is_dir())
}

/// The processes whose parent is `parent`.
fn children(parent: u32) -> Vec<u32> {
    let processes = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    processes
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| parent_in(&stat))
                == Some(parent)
        })
        .collect()
}

/// The parent named in the text of `/proc/<pid>/stat`: the second field
/// after the name of the program, which is in brackets and may itself hold
/// brackets and blanks.
fn parent_in(stat: &str) -> Option<u32> {
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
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

#[cfg(test)]
mod tests {
    use std::io::{IoSlice, Read, Seek, Write};
    use std::mem::MaybeUninit;

    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};

    use super::*;

    /// A file that stands for a socket or a terminal, and tells which.
    fn marked(text: &str) -> std::fs::File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file
    }

    fn mark(fd: OwnedFd) -> String {
        let mut file = std::fs::File::from(fd);
        file.rewind().unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        text
    }

    /// Sends bytes that are no message of this build, with a descriptor.
    fn send_unreadable(to: &OwnedFd, bytes: &[u8], file: &std::fs::File) {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        let fds = [file.as_fd()];
        ancillary.push(SendAncillaryMessage::ScmRights(&fds));
        rustix::net::sendmsg(
            to,
            &[IoSlice::new(bytes)],
            &mut ancillary,
            SendFlags::NOSIGNAL,
        )
        .unwrap();
    }

    fn adopt(pane: PaneId, pid: u32) -> ToWorker {
        ToWorker::Adopt {
            pane,
            pid,
            exit: None,
        }
    }

    #[test]
    fn everything_a_keeper_hands_over_is_taken() {
        let (sender, receiver) = wire::pair().unwrap();
        let listener = OwnedFd::from(marked("socket"));
        let (one, two) = (PaneId::new(), PaneId::new());
        let mut panes = HashMap::new();
        for (pane, pid, exit) in [(one, 11, None), (two, 12, Some(Exit::default()))] {
            let master = OwnedFd::from(marked(&format!("terminal {pid}")));
            panes.insert(pane, Kept { master, pid, exit });
        }
        announce(&sender, &listener, &panes).unwrap();
        drop(sender);

        let (listener, mut taken) = take_over(&receiver);
        assert_eq!(mark(listener.unwrap()), "socket");
        assert_eq!(taken.len(), 2);
        let kept = taken.remove(&one).unwrap();
        assert_eq!((kept.pid, kept.exit), (11, None));
        assert_eq!(mark(kept.master), "terminal 11");
        let kept = taken.remove(&two).unwrap();
        assert_eq!((kept.pid, kept.exit), (12, Some(Exit::default())));
    }

    /// The keeper before this one may be a build that says things another
    /// way. What it holds must not all be lost for that.
    #[test]
    fn what_cannot_be_read_costs_no_more_than_itself() {
        let (sender, receiver) = wire::pair().unwrap();
        let pane = PaneId::new();
        // The socket comes first, whatever is said about it.
        send_unreadable(&sender, &[0x00], &marked("socket"));
        // A terminal nothing can be made of.
        send_unreadable(&sender, b"\x01 not a message", &marked("lost"));
        // A message of a kind added later.
        send_unreadable(&sender, &[0x82, 0x18, 0x63, 0xa0], &marked("new"));
        wire::send(&sender, &adopt(pane, 7), Some(marked("terminal").as_fd())).unwrap();
        // No word that this was all: the other end is closed.
        drop(sender);

        let (listener, mut taken) = take_over(&receiver);
        assert_eq!(mark(listener.unwrap()), "socket");
        assert_eq!(taken.len(), 1);
        assert_eq!(mark(taken.remove(&pane).unwrap().master), "terminal");
    }

    #[test]
    fn a_program_starts_at_home_where_its_directory_is_gone() {
        let home = tempfile::tempdir().unwrap();
        let env = [("HOME".to_owned(), home.path().display().to_string())];
        let there = home.path().join("project");
        std::fs::create_dir(&there).unwrap();
        assert_eq!(directory(Some(there.clone()), &env), Some(there.clone()));
        std::fs::remove_dir(&there).unwrap();
        assert_eq!(directory(Some(there), &env), Some(home.path().to_owned()));
        assert_eq!(directory(None, &env), Some(home.path().to_owned()));
        assert_eq!(directory(Some("/nowhere/at/all".into()), &[]), None);
    }

    #[test]
    fn the_children_of_a_process_are_found() {
        assert_eq!(parent_in("77 (bash) S 42 77 77 0 -1"), Some(42));
        assert_eq!(parent_in("77 (a b) c) d) R 1234 77"), Some(1234));
        assert_eq!(parent_in("77 (bash"), None);
        assert_eq!(parent_in(""), None);

        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let ours = children(std::process::id());
        assert!(ours.contains(&child.id()), "{ours:?}");
        assert!(!ours.contains(&std::process::id()));
        child.kill().unwrap();
        // One that has ended and is not waited for is still a child.
        std::thread::sleep(Duration::from_millis(100));
        assert!(children(std::process::id()).contains(&child.id()));
        child.wait().unwrap();
        assert!(!children(std::process::id()).contains(&child.id()));
    }

    #[test]
    fn a_terminal_is_not_mistaken_for_the_socket() {
        let (sender, receiver) = wire::pair().unwrap();
        let pane = PaneId::new();
        wire::send(&sender, &adopt(pane, 7), Some(marked("terminal").as_fd())).unwrap();
        send_unreadable(&sender, &[0x00], &marked("not the socket"));
        wire::send(&sender, &ToWorker::Ready, None).unwrap();

        let (listener, taken) = take_over(&receiver);
        assert!(listener.is_none());
        assert_eq!(taken.len(), 1);
    }
}
