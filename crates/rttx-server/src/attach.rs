//! `rttx-server attach`: a client's way in.
//!
//! A client never opens the server's socket itself. It runs this command,
//! locally or through ssh, and speaks the protocol over its standard input
//! and output. The command starts the server when none is running.

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::paths::Paths;

/// How long a starting server gets to open its socket.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// A log larger than this is set aside when the server starts.
const MAX_LOG: u64 = 4 * 1024 * 1024;

/// Relays between standard input/output and the server until either ends.
pub(crate) fn run(paths: &Paths) -> io::Result<()> {
    let mut from_server = connect(paths)?;
    let mut to_server = from_server.try_clone()?;
    // Plain descriptors: the standard streams of the library buffer lines.
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut output = File::from(io::stdout().as_fd().try_clone_to_owned()?);

    std::thread::spawn(move || {
        let _ = relay(&mut input, &mut to_server);
        // The client is gone: let the server see the end of its messages.
        let _ = to_server.shutdown(Shutdown::Write);
    });
    relay(&mut from_server, &mut output)
}

/// Passes bytes on as they arrive, until the source ends.
///
/// Not `io::copy`: between a pipe and a socket it splices in the kernel,
/// which was seen to hold a message back until more data followed.
fn relay(from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => to.write_all(&buffer[..count])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Connects to the server, starting it first if there is none.
pub(crate) fn connect(paths: &Paths) -> io::Result<UnixStream> {
    let socket = paths.socket();
    if let Ok(stream) = UnixStream::connect(&socket) {
        return Ok(stream);
    }
    paths.create()?;
    start_keeper(paths)?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match UnixStream::connect(&socket) {
            Ok(stream) => return Ok(stream),
            Err(error) if Instant::now() >= deadline => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// Starts the server in the background, detached from this command.
fn start_keeper(paths: &Paths) -> io::Result<()> {
    let path = paths.log();
    if std::fs::metadata(&path).is_ok_and(|log| log.len() > MAX_LOG) {
        std::fs::rename(&path, path.with_extension("log.old"))?;
    }
    let log = File::options().create(true).append(true).open(&path)?;
    let mut keeper = Command::new(std::env::current_exe()?)
        .arg("keeper")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    // The keeper outlives this command. Should it end first, collect it.
    std::thread::spawn(move || {
        let _ = keeper.wait();
    });
    Ok(())
}
