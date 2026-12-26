//! Messages between the keeper and the worker.
//!
//! Messages travel over a sequenced-packet socket, one message per packet,
//! optionally with one file descriptor attached.
//!
//! A keeper and its worker are the same build. But a keeper also hands its
//! terminals to the keeper that replaces it in these messages, and that
//! one is another build: what the old one writes, the new one has to read,
//! or every program running in a pane is lost to an update. The messages
//! are therefore written by the rules of [`rttx_proto::cbor`], and the
//! tests keep what a released build wrote. A message of a kind the reader
//! does not know is skipped.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;

use minicbor::{Decode, Encode};
use rttx_proto::cbor;
use rttx_proto::ids::PaneId;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};

/// Largest message. A spawn request carries a whole environment.
const MAX_MESSAGE: usize = 192 * 1024;

/// How a program ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct Exit {
    #[n(0)]
    pub(crate) code: Option<i32>,
    #[n(1)]
    pub(crate) signal: Option<i32>,
}

/// A program to start on a new terminal.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) struct SpawnRequest {
    #[n(0)]
    pub(crate) pane: PaneId,
    #[n(1)]
    pub(crate) program: String,
    #[n(2)]
    #[cbor(default)]
    pub(crate) args: Vec<String>,
    /// The complete environment; nothing is inherited.
    #[n(3)]
    #[cbor(default)]
    pub(crate) env: Vec<(String, String)>,
    #[n(4)]
    pub(crate) cwd: Option<PathBuf>,
    #[n(5)]
    pub(crate) cols: u16,
    #[n(6)]
    pub(crate) rows: u16,
}

/// What the keeper tells the worker. Also the format in which a keeper hands
/// its terminals to the keeper that replaces it.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) enum ToWorker {
    /// The socket clients connect to. Comes with its descriptor.
    #[n(0)]
    Listener,
    /// A terminal that already exists. Comes with its descriptor.
    #[n(1)]
    Adopt {
        #[n(0)]
        pane: PaneId,
        #[n(1)]
        pid: u32,
        #[n(2)]
        exit: Option<Exit>,
    },
    /// Every existing terminal has been announced.
    #[n(2)]
    Ready,
    /// The program asked for is running. Comes with the terminal's descriptor.
    #[n(3)]
    Spawned {
        #[n(0)]
        pane: PaneId,
        #[n(1)]
        pid: u32,
    },
    /// The program asked for could not be started.
    #[n(4)]
    SpawnFailed {
        #[n(0)]
        pane: PaneId,
        #[n(1)]
        #[cbor(default)]
        message: String,
    },
    /// A program ended.
    #[n(5)]
    Exited {
        #[n(0)]
        pane: PaneId,
        #[n(1)]
        #[cbor(default)]
        exit: Exit,
    },
}

/// What the worker asks of the keeper.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub(crate) enum ToKeeper {
    /// Start a program on a new terminal.
    #[n(0)]
    Spawn(#[n(0)] SpawnRequest),
    /// Let go of a terminal whose pane is gone.
    #[n(1)]
    Forget {
        #[n(0)]
        pane: PaneId,
    },
    /// Once this worker has exited, continue as another executable.
    #[n(2)]
    Exec {
        #[n(0)]
        executable: PathBuf,
    },
    /// Once this worker has exited, exit too.
    #[n(3)]
    Stop,
}

/// Sends one message, with a descriptor if given.
pub(crate) fn send<T: Encode<()>>(
    socket: impl AsFd,
    message: &T,
    fd: Option<BorrowedFd<'_>>,
) -> io::Result<()> {
    let bytes = cbor::to_vec(message).map_err(io::Error::other)?;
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

/// What came in one packet.
pub(crate) struct Packet<T> {
    /// What it says: `Ok(None)` when it is of a kind this build does not
    /// know, an error when it cannot be read at all.
    pub(crate) message: Result<Option<T>, cbor::Error>,
    /// The descriptor that came with it.
    pub(crate) fd: Option<OwnedFd>,
}

/// Receives one packet, whatever is in it; `None` when the other side is
/// gone.
pub(crate) fn recv_packet<T: for<'b> Decode<'b, ()>>(
    socket: impl AsFd,
) -> io::Result<Option<Packet<T>>> {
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
    Ok(Some(Packet {
        message: cbor::from_slice(&bytes[..received.bytes]),
        fd,
    }))
}

/// Receives one message; `None` when the other side is gone.
///
/// A message of a kind this build does not know is skipped, and a
/// descriptor that came with it is closed.
pub(crate) fn recv<T: for<'b> Decode<'b, ()>>(
    socket: impl AsFd,
) -> io::Result<Option<(T, Option<OwnedFd>)>> {
    loop {
        let Some(packet) = recv_packet(&socket)? else {
            return Ok(None);
        };
        if let Some(message) = packet.message.map_err(io::Error::other)? {
            return Ok(Some((message, packet.fd)));
        }
        tracing::warn!("skipped a message of a kind this build does not know");
    }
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

    /// What the build that first wrote these messages by the rules of
    /// `rttx_proto::cbor` sends to the keeper that replaces it. A keeper
    /// that could not read this would end every program of every pane
    /// when it takes over. These bytes are never changed.
    const HANDED_OVER: [&[u8]; 4] = [
        &[0x82, 0x00, 0xa0],
        &[
            0x82, 0x01, 0xa2, 0x00, 0x50, 0x01, 0x90, 0x00, 0x00, 0x00, 0x00, 0x70, 0x00, 0x80,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x19, 0x10, 0x92,
        ],
        &[
            0x82, 0x01, 0xa3, 0x00, 0x50, 0x01, 0x90, 0x00, 0x00, 0x00, 0x00, 0x70, 0x00, 0x80,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x19, 0x10, 0x92, 0x02, 0xa1, 0x01,
            0x09,
        ],
        &[0x82, 0x02, 0xa0],
    ];

    fn handed_over() -> [ToWorker; 4] {
        let pane = PaneId::from_uuid(uuid::Uuid::from_u128(
            0x0190_0000_0000_7000_8000_0000_0000_0001,
        ));
        [
            ToWorker::Listener,
            ToWorker::Adopt {
                pane,
                pid: 4242,
                exit: None,
            },
            ToWorker::Adopt {
                pane,
                pid: 4242,
                exit: Some(Exit {
                    code: None,
                    signal: Some(9),
                }),
            },
            ToWorker::Ready,
        ]
    }

    #[test]
    fn what_an_older_keeper_hands_over_is_read() {
        for (bytes, message) in HANDED_OVER.iter().zip(handed_over()) {
            assert_eq!(
                cbor::from_slice::<ToWorker>(bytes).unwrap(),
                Some(message.clone()),
                "{bytes:02x?}"
            );
            assert_eq!(cbor::to_vec(&message).unwrap(), *bytes, "{message:?}");
        }
    }

    #[test]
    fn what_a_newer_keeper_or_worker_says_in_new_ways_is_skipped() {
        let (a, b) = pair().unwrap();
        for message in handed_over() {
            let bytes = cbor::to_vec(&message).unwrap();
            // More said about a terminal does not hide the terminal.
            for newer in cbor::future::with_new_fields(&bytes) {
                assert_eq!(cbor::from_slice(&newer).unwrap(), Some(message.clone()));
            }
            // A message of a new kind is passed over, with its descriptor.
            let newer = &cbor::future::with_new_variants(&bytes)[0];
            let file = tempfile::tempfile().unwrap();
            let mut ancillary_space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut ancillary = SendAncillaryBuffer::new(&mut ancillary_space);
            let fds = [file.as_fd()];
            ancillary.push(SendAncillaryMessage::ScmRights(&fds));
            rustix::net::sendmsg(
                &a,
                &[IoSlice::new(newer)],
                &mut ancillary,
                SendFlags::NOSIGNAL,
            )
            .unwrap();
            send(&a, &message, None).unwrap();
            assert_eq!(recv::<ToWorker>(&b).unwrap().unwrap().0, message);
        }
    }

    #[test]
    fn a_closed_peer_reads_as_the_end() {
        let (a, b) = pair().unwrap();
        drop(a);
        assert!(recv::<ToKeeper>(&b).unwrap().is_none());
    }
}
