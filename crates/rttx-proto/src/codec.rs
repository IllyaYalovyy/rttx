//! Framing: a little-endian `u32` length, then that many bytes.
//!
//! What the bytes are is told by the first of them. The two messages of the
//! [first exchange](crate::hello) start with bytes that no other message
//! starts with; every other frame is a message written by the rules of
//! [`crate::cbor`].

use std::io;
use std::marker::PhantomData;

use bytes::{Buf, BufMut, BytesMut};
use minicbor::{Decode, Encode};
use tokio_util::codec::{Decoder, Encoder};

use crate::cbor;
use crate::hello::{HELLO, Hello, NotHello, REPLACE};

/// Largest accepted message. A full frame of a very large pane is well under
/// one megabyte; anything near this limit is a bug or a hostile peer.
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

/// Bytes of the length that precedes every message.
pub const HEADER_LEN: usize = 4;

/// Why a message could not be encoded or decoded.
#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    /// The transport failed.
    #[error("transport error: {0}")]
    Io(#[from] io::Error),
    /// A message exceeds [`MAX_FRAME_LEN`].
    #[error("message of {0} bytes exceeds the {MAX_FRAME_LEN} byte limit")]
    TooLarge(usize),
    /// The bytes are not a valid message of the expected type.
    #[error("malformed message: {0}")]
    Malformed(#[from] cbor::Error),
    /// The first message is not the hello of rttx.
    #[error(transparent)]
    NotHello(#[from] NotHello),
}

/// What is sent in one frame.
#[derive(Debug)]
pub enum Outgoing<'a, T> {
    /// The first message of a connection.
    Hello(&'a Hello),
    /// Asks a server to become the version of the client that sends it:
    /// the one of the `rttx-server attach` that carries the connection.
    /// Every pane's program keeps running. No answer; the connection
    /// closes, and the next one reaches the new server.
    ///
    /// A server of any version understands it, and it is the one message a
    /// server accepts from a client whose protocol differs from its own.
    Replace,
    /// Any other message.
    Message(&'a T),
}

// Not derived: that would ask `T` to be `Clone`.
impl<T> Clone for Outgoing<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Outgoing<'_, T> {}

/// What arrived in one frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Incoming<T> {
    /// The first message of a connection.
    Hello(Hello),
    /// See [`Outgoing::Replace`].
    Replace,
    /// Any other message.
    Message(T),
    /// A message of a kind this build does not know: a newer one sent it.
    /// It is to be ignored.
    Unknown,
}

/// Encodes what goes into one frame, with its length.
///
/// # Errors
/// Fails if the message cannot be written or exceeds [`MAX_FRAME_LEN`].
pub fn encode<T: Encode<()>>(outgoing: Outgoing<'_, T>) -> Result<Vec<u8>, CodecError> {
    let body = match outgoing {
        Outgoing::Hello(hello) => hello.to_bytes(),
        Outgoing::Replace => REPLACE.to_vec(),
        Outgoing::Message(message) => cbor::to_vec(message)?,
    };
    let len = body.len();
    if len > MAX_FRAME_LEN {
        return Err(CodecError::TooLarge(len));
    }
    let header = u32::try_from(len).map_err(|_| CodecError::TooLarge(len))?;
    let mut out = Vec::with_capacity(HEADER_LEN + len);
    out.extend(header.to_le_bytes());
    out.extend(body);
    Ok(out)
}

/// The length of the message whose header this is.
///
/// # Errors
/// Fails if the message exceeds [`MAX_FRAME_LEN`].
pub fn body_len(header: [u8; HEADER_LEN]) -> Result<usize, CodecError> {
    let len = usize::try_from(u32::from_le_bytes(header)).unwrap_or(usize::MAX);
    if len > MAX_FRAME_LEN {
        return Err(CodecError::TooLarge(len));
    }
    Ok(len)
}

/// Decodes what one frame holds, without its length.
///
/// # Errors
/// Fails if the bytes are no message.
pub fn decode<T: for<'b> Decode<'b, ()>>(body: &[u8]) -> Result<Incoming<T>, CodecError> {
    if body == REPLACE {
        return Ok(Incoming::Replace);
    }
    if body.first() == Some(&HELLO) {
        return Ok(Incoming::Hello(Hello::from_bytes(body)?));
    }
    Ok(cbor::from_slice(body)?.map_or(Incoming::Unknown, Incoming::Message))
}

/// Stream codec that sends `Out` messages and receives `In` messages.
#[derive(Debug)]
pub struct Codec<Out, In> {
    _types: PhantomData<fn(Out) -> In>,
}

impl<Out, In> Codec<Out, In> {
    /// Creates a codec.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            _types: PhantomData,
        }
    }
}

impl<Out, In> Default for Codec<Out, In> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Out, In> Clone for Codec<Out, In> {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl<Out: Encode<()>, In> Encoder<Outgoing<'_, Out>> for Codec<Out, In> {
    type Error = CodecError;

    fn encode(
        &mut self,
        outgoing: Outgoing<'_, Out>,
        dst: &mut BytesMut,
    ) -> Result<(), CodecError> {
        dst.put_slice(&encode(outgoing)?);
        Ok(())
    }
}

impl<Out, In: for<'b> Decode<'b, ()>> Decoder for Codec<Out, In> {
    type Item = Incoming<In>;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        let Some(header) = src.first_chunk::<HEADER_LEN>() else {
            return Ok(None);
        };
        let len = body_len(*header)?;
        if src.len() < HEADER_LEN + len {
            src.reserve(HEADER_LEN + len - src.len());
            return Ok(None);
        }
        src.advance(HEADER_LEN);
        let body = src.split_to(len);
        decode(&body).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use uuid::Uuid;

    use super::*;
    use crate::PaneId;
    use crate::input::{Input, KeyEvent};
    use crate::message::{ClientMessage, ServerMessage};

    type ClientCodec = Codec<ClientMessage, ClientMessage>;

    fn sample() -> ClientMessage {
        ClientMessage::Input {
            pane: PaneId::new(),
            input: Input::Key(KeyEvent::char('x')),
        }
    }

    fn hello() -> Hello {
        Hello {
            protocol: 3,
            build: "b".to_owned(),
            name: "n".to_owned(),
            id: Uuid::from_bytes([7; 16]),
        }
    }

    #[test]
    fn message_round_trips() {
        let mut codec = ClientCodec::new();
        let mut buffer = BytesMut::new();
        codec
            .encode(Outgoing::Message(&sample()), &mut buffer)
            .unwrap();
        let first = sample();
        codec
            .encode(Outgoing::Message(&first), &mut buffer)
            .unwrap();
        assert!(codec.decode(&mut buffer).unwrap().is_some());
        assert_eq!(
            codec.decode(&mut buffer).unwrap(),
            Some(Incoming::Message(first))
        );
        assert_eq!(codec.decode(&mut buffer).unwrap(), None);
    }

    #[test]
    fn the_first_exchange_is_told_from_the_messages_after_it() {
        let mut codec = ClientCodec::new();
        let mut buffer = BytesMut::new();
        let outgoing = [
            Outgoing::Hello(&hello()),
            Outgoing::Replace,
            Outgoing::Message(&sample()),
        ];
        for outgoing in outgoing {
            codec.encode(outgoing, &mut buffer).unwrap();
        }
        assert_eq!(
            codec.decode(&mut buffer).unwrap(),
            Some(Incoming::Hello(hello()))
        );
        assert_eq!(codec.decode(&mut buffer).unwrap(), Some(Incoming::Replace));
        assert!(matches!(
            codec.decode(&mut buffer).unwrap(),
            Some(Incoming::Message(ClientMessage::Input { .. }))
        ));
    }

    #[test]
    fn no_message_starts_as_the_first_exchange_does() {
        let client = cbor::to_vec(&sample()).unwrap();
        let server =
            cbor::to_vec(&ServerMessage::Event(crate::Event::Bell(PaneId::new()))).unwrap();
        for body in [client, server] {
            assert!(body[0] > REPLACE[0], "{body:02x?}");
        }
    }

    #[test]
    fn a_message_of_a_newer_build_is_unknown_and_the_next_one_is_read() {
        let mut codec = ClientCodec::new();
        let mut buffer = BytesMut::new();
        let newer = cbor::future::with_new_variants(&cbor::to_vec(&sample()).unwrap());
        buffer.put_u32_le(u32::try_from(newer[0].len()).unwrap());
        buffer.put_slice(&newer[0]);
        codec
            .encode(Outgoing::Message(&sample()), &mut buffer)
            .unwrap();
        assert_eq!(codec.decode(&mut buffer).unwrap(), Some(Incoming::Unknown));
        assert!(matches!(
            codec.decode(&mut buffer).unwrap(),
            Some(Incoming::Message(_))
        ));
    }

    #[test]
    fn partial_message_waits_for_more_bytes() {
        let bytes = encode(Outgoing::Message(&sample())).unwrap();
        let mut codec = ClientCodec::new();
        let mut buffer = BytesMut::new();
        for chunk in bytes.chunks(3) {
            assert_eq!(codec.decode(&mut buffer).unwrap(), None);
            buffer.put_slice(chunk);
        }
        assert!(codec.decode(&mut buffer).unwrap().is_some());
    }

    #[test]
    fn oversized_length_is_rejected_before_buffering() {
        let mut buffer = BytesMut::new();
        buffer.put_u32_le(u32::MAX);
        let error = ClientCodec::new().decode(&mut buffer).unwrap_err();
        assert!(matches!(error, CodecError::TooLarge(_)));
    }

    #[test]
    fn garbage_is_malformed_not_a_panic() {
        let mut buffer = BytesMut::new();
        buffer.put_u32_le(3);
        buffer.put_slice(&[0xff, 0xff, 0xff]);
        let error = ClientCodec::new().decode(&mut buffer).unwrap_err();
        assert!(matches!(error, CodecError::Malformed(_)));
    }

    #[test]
    fn a_hello_of_something_else_is_an_error() {
        let mut buffer = BytesMut::new();
        buffer.put_u32_le(5);
        buffer.put_slice(b"\0HTTP");
        let error = ClientCodec::new().decode(&mut buffer).unwrap_err();
        assert!(matches!(error, CodecError::NotHello(NotHello::Stranger)));
    }
}
