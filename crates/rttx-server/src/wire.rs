//! Messages between the keeper and the worker.
//!
//! The two are always the same build, so this format is free to change.
//! Messages travel over a sequenced-packet socket, one message per packet,
//! optionally with one file descriptor attached.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;

use rttx_proto::ids::PaneId;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Largest message. A spawn request carries a whole environment.
const MAX_MESSAGE: usize = 192 * 1024;

/// How a program ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Exit {
    pub(crate) code: Option<i32>,
    pub(crate) signal: Option<i32>,
}

/// A program to start on a new terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SpawnRequest {
    pub(crate) pane: PaneId,
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
    /// The complete environment; nothing is inherited.
    pub(crate) env: Vec<(String, String)>,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
}

/// What the keeper tells the worker. Also the format in which a keeper hands
/// its terminals to the keeper that replaces it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ToWorker {
    /// The socket clients connect to. Comes with its descriptor.
    Listener,
    /// A terminal that already exists. Comes with its descriptor.
    Adopt {
        pane: PaneId,
        pid: u32,
        exit: Option<Exit>,
    },
    /// Every existing terminal has been announced.
    Ready,
    /// The program asked for is running. Comes with the terminal's descriptor.
    Spawned { pane: PaneId, pid: u32 },
    /// The program asked for could not be started.
    SpawnFailed { pane: PaneId, message: String },
    /// A program ended.
    Exited { pane: PaneId, exit: Exit },
}

/// What the worker asks of the keeper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ToKeeper {
    /// Start a program on a new terminal.
    Spawn(SpawnRequest),
    /// Let go of a terminal whose pane is gone.
    Forget { pane: PaneId },
    /// Once this worker has exited, continue as another executable.
    Exec { executable: PathBuf },
    /// Once this worker has exited, exit too.
    Stop,
}

/// Sends one message, with a descriptor if given.
pub(crate) fn send<T: Serialize>(
    socket: impl AsFd,
    message: &T,
    fd: Option<BorrowedFd<'_>>,
) -> io::Result<()> {
    let bytes = postcard::to_stdvec(message).map_err(io::Error::other)?;
    if bytes.len() > MAX_MESSAGE {
        return Err(io::Error::other("message too large"));
    }
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    let fds = fd.as_slice();
    if !fds.is_empty() {
        ancillary.push(SendAncillaryMessage::ScmRights(fds));
    }
    rustix::net::sendmsg(
        socket,
        &[IoSlice::new(&bytes)],
        &mut ancillary,
        SendFlags::NOSIGNAL,
    )?;
    Ok(())
}

/// Receives one message; `None` when the other side is gone.
pub(crate) fn recv<T: DeserializeOwned>(
    socket: impl AsFd,
) -> io::Result<Option<(T, Option<OwnedFd>)>> {
    let mut bytes = vec![0; MAX_MESSAGE];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let received = rustix::net::recvmsg(
        socket,
        &mut [IoSliceMut::new(&mut bytes)],
        &mut ancillary,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    if received.bytes == 0 {
        return Ok(None);
    }
    let fd = ancillary
        .drain()
        .filter_map(|message| match message {
            RecvAncillaryMessage::ScmRights(fds) => Some(fds),
            _ => None,
        })
        .flatten()
        .next();
    let message = postcard::from_bytes(&bytes[..received.bytes]).map_err(io::Error::other)?;
    Ok(Some((message, fd)))
}

/// A connected pair of sockets for these messages.
pub(crate) fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
    use rustix::net::{AddressFamily, SocketFlags, SocketType};
    Ok(rustix::net::socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, Write};

    use super::*;

    #[test]
    fn a_message_arrives_with_its_descriptor() {
        let (a, b) = pair().unwrap();
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"through the socket").unwrap();
        let pane = PaneId::new();

        send(&a, &ToWorker::Spawned { pane, pid: 42 }, Some(file.as_fd())).unwrap();
        let (message, fd) = recv::<ToWorker>(&b).unwrap().unwrap();

        assert_eq!(message, ToWorker::Spawned { pane, pid: 42 });
        let mut received = std::fs::File::from(fd.unwrap());
        received.rewind().unwrap();
        let mut text = String::new();
        received.read_to_string(&mut text).unwrap();
        assert_eq!(text, "through the socket");
    }

    #[test]
    fn messages_keep_their_boundaries_and_order() {
        let (a, b) = pair().unwrap();
        send(&a, &ToKeeper::Stop, None).unwrap();
        send(
            &a,
            &ToKeeper::Forget {
                pane: PaneId::new(),
            },
            None,
        )
        .unwrap();
        assert_eq!(recv::<ToKeeper>(&b).unwrap().unwrap().0, ToKeeper::Stop);
        assert!(matches!(
            recv::<ToKeeper>(&b).unwrap().unwrap().0,
            ToKeeper::Forget { .. }
        ));
    }

    #[test]
    fn a_closed_peer_reads_as_the_end() {
        let (a, b) = pair().unwrap();
        drop(a);
        assert!(recv::<ToKeeper>(&b).unwrap().is_none());
    }
}
