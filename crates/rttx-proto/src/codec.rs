//! Framing: a little-endian `u32` length followed by a postcard message.

use std::io;
use std::marker::PhantomData;

use bytes::{Buf, BufMut, BytesMut};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio_util::codec::{Decoder, Encoder};

/// Largest accepted message. A full frame of a very large pane is well under
/// one megabyte; anything near this limit is a bug or a hostile peer.
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

const HEADER_LEN: usize = 4;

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
    Malformed(#[from] postcard::Error),
}

/// Encodes one message with its length prefix.
///
/// # Errors
/// Fails if the message cannot be serialized or exceeds [`MAX_FRAME_LEN`].
pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, CodecError> {
    let mut out = vec![0u8; HEADER_LEN];
    out = postcard::to_extend(message, out)?;
    let len = out.len() - HEADER_LEN;
    if len > MAX_FRAME_LEN {
        return Err(CodecError::TooLarge(len));
    }
    let header = u32::try_from(len).map_err(|_| CodecError::TooLarge(len))?;
    out[..HEADER_LEN].copy_from_slice(&header.to_le_bytes());
    Ok(out)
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

impl<Out: Serialize, In> Encoder<&Out> for Codec<Out, In> {
    type Error = CodecError;

    fn encode(&mut self, message: &Out, dst: &mut BytesMut) -> Result<(), Self::Error> {
        dst.put_slice(&encode(message)?);
        Ok(())
    }
}

impl<Out, In: DeserializeOwned> Decoder for Codec<Out, In> {
    type Item = In;
    type Error = CodecError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        let Some(header) = src.first_chunk::<HEADER_LEN>() else {
            return Ok(None);
        };
        let len = usize::try_from(u32::from_le_bytes(*header)).unwrap_or(usize::MAX);
        if len > MAX_FRAME_LEN {
            return Err(CodecError::TooLarge(len));
        }
        if src.len() < HEADER_LEN + len {
            src.reserve(HEADER_LEN + len - src.len());
            return Ok(None);
        }
        src.advance(HEADER_LEN);
        let body = src.split_to(len);
        Ok(Some(postcard::from_bytes(&body)?))
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::input::{Input, KeyEvent};
    use crate::message::Hello;
    use crate::message::{ClientMessage, ServerMessage};
    use crate::{MAGIC, PaneId};
    use uuid::Uuid;

    type ClientCodec = Codec<ClientMessage, ClientMessage>;

    fn sample() -> ClientMessage {
        ClientMessage::Input {
            pane: PaneId::new(),
            input: Input::Key(KeyEvent::char('x')),
        }
    }

    #[test]
    fn message_round_trips() {
        let mut codec = ClientCodec::new();
        let mut buffer = BytesMut::new();
        codec.encode(&sample(), &mut buffer).unwrap();
        let first = sample();
        codec.encode(&first, &mut buffer).unwrap();
        assert!(codec.decode(&mut buffer).unwrap().is_some());
        assert_eq!(codec.decode(&mut buffer).unwrap(), Some(first));
        assert_eq!(codec.decode(&mut buffer).unwrap(), None);
    }

    #[test]
    fn partial_message_waits_for_more_bytes() {
        let bytes = encode(&sample()).unwrap();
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

    /// The hello messages are the one part of the format that can never
    /// change: a peer of any version must be able to read the version field.
    #[test]
    fn hello_layout_is_frozen() {
        let hello = Hello {
            magic: MAGIC,
            protocol: 1,
            build: "b".into(),
            name: "n".into(),
            id: Uuid::from_bytes([7; 16]),
        };
        let mut expected_tail = vec![b'R', b'T', b'T', b'X', 1, 1, b'b', 1, b'n', 16];
        expected_tail.extend([7; 16]);

        let client = encode(&ClientMessage::Hello(hello.clone())).unwrap();
        assert_eq!(client[HEADER_LEN], 0, "Hello must stay the first variant");
        assert_eq!(&client[HEADER_LEN + 1..], expected_tail);

        let server = encode(&ServerMessage::Hello(hello)).unwrap();
        assert_eq!(server[HEADER_LEN], 0, "Hello must stay the first variant");
        assert_eq!(&server[HEADER_LEN + 1..], expected_tail);
    }
}
