//! The first exchange of a connection, which never changes.
//!
//! Everything else about the protocol may grow, and one day may have to be
//! replaced. What lets a client and a server of any two versions find that
//! out, and lets the client replace the server, is this exchange. Its bytes
//! are therefore laid down here by hand and not left to an encoding:
//!
//! ```text
//! hello   = 0x00 "RTTX" protocol build name 0x10 id
//! replace = 0x01
//!
//! protocol   = number                  ; see `PROTOCOL_VERSION`
//! build,name = number of bytes, UTF-8
//! id         = 16 bytes
//! number     = base 128, low bits first, the high bit says that more follow
//! ```
//!
//! Bytes after the identifier are ignored, so that a later build may say
//! more about itself to those that can read it.

use uuid::Uuid;

/// First bytes of a hello after its kind; rejects peers that are not rttx.
pub const MAGIC: [u8; 4] = *b"RTTX";

/// First byte of a [`Hello`]. No later message starts with it.
pub const HELLO: u8 = 0;

/// The whole message that asks a server to become the version of the client
/// that sends it. No later message starts with its byte.
pub const REPLACE: [u8; 1] = [1];

/// Longest name of a build or of a host that is read.
const MAX_TEXT: usize = 1024;

/// The first message in each direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    /// The sender's [`crate::PROTOCOL_VERSION`].
    pub protocol: u32,
    /// Human-readable build of the sender, for messages and logs, and to
    /// tell which of two builds is the newer one.
    pub build: String,
    /// Host name of the sender, shown to other clients as a pane's holder.
    pub name: String,
    /// The client's identifier, or an identifier of this server run.
    pub id: Uuid,
}

/// Why bytes are not a [`Hello`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NotHello {
    /// The peer is something else than rttx.
    #[error("the other side is not rttx")]
    Stranger,
    /// The message ends too early or holds text that is none.
    #[error("the hello of the other side is damaged")]
    Damaged,
}

impl Hello {
    /// The bytes of the message.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![HELLO];
        bytes.extend(MAGIC);
        number(&mut bytes, u64::from(self.protocol));
        for text in [&self.build, &self.name] {
            number(&mut bytes, text.len() as u64);
            bytes.extend(text.as_bytes());
        }
        bytes.push(16);
        bytes.extend(self.id.as_bytes());
        bytes
    }

    /// Reads the message.
    ///
    /// # Errors
    /// Fails if the bytes are not a hello of rttx.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotHello> {
        let mut rest = bytes
            .strip_prefix(&[HELLO])
            .and_then(|rest| rest.strip_prefix(&MAGIC))
            .ok_or(NotHello::Stranger)?;
        let protocol = read_number(&mut rest)
            .and_then(|protocol| u32::try_from(protocol).ok())
            .ok_or(NotHello::Damaged)?;
        let build = read_text(&mut rest).ok_or(NotHello::Damaged)?;
        let name = read_text(&mut rest).ok_or(NotHello::Damaged)?;
        let id = rest
            .strip_prefix(&[16])
            .and_then(|rest| rest.first_chunk::<16>())
            .ok_or(NotHello::Damaged)?;
        Ok(Self {
            protocol,
            build,
            name,
            id: Uuid::from_bytes(*id),
        })
    }
}

fn number(bytes: &mut Vec<u8>, mut value: u64) {
    loop {
        let low = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value == 0 {
            bytes.push(low);
            return;
        }
        bytes.push(low | 0x80);
    }
}

fn read_number(rest: &mut &[u8]) -> Option<u64> {
    let mut value = 0_u64;
    for shift in (0..64).step_by(7) {
        let (&byte, after) = rest.split_first()?;
        *rest = after;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn read_text(rest: &mut &[u8]) -> Option<String> {
    let len = usize::try_from(read_number(rest)?).ok()?;
    if len > MAX_TEXT {
        return None;
    }
    let (text, after) = rest.split_at_checked(len)?;
    *rest = after;
    String::from_utf8(text.to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn hello() -> Hello {
        Hello {
            protocol: 2,
            build: "2.0.0-alpha.1".to_owned(),
            name: "desk".to_owned(),
            id: Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef),
        }
    }

    /// What the first build of rttx 2 sent, taken from it. Servers that old
    /// are running, and a client has to be able to replace them.
    const FIRST: &[u8] = &[
        0x00, 0x52, 0x54, 0x54, 0x58, 0x02, 0x0d, 0x32, 0x2e, 0x30, 0x2e, 0x30, 0x2d, 0x61, 0x6c,
        0x70, 0x68, 0x61, 0x2e, 0x31, 0x04, 0x64, 0x65, 0x73, 0x6b, 0x10, 0x01, 0x23, 0x45, 0x67,
        0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
    ];

    #[test]
    fn the_bytes_are_those_of_the_first_build() {
        assert_eq!(hello().to_bytes(), FIRST);
        assert_eq!(Hello::from_bytes(FIRST), Ok(hello()));
        assert_eq!(REPLACE, [0x01]);
    }

    #[test]
    fn large_numbers_and_long_texts_take_more_bytes() {
        let hello = Hello {
            protocol: 70_000,
            build: "x".repeat(200),
            ..hello()
        };
        let bytes = hello.to_bytes();
        // As the first build wrote them.
        assert_eq!(bytes[5..11], [0xf0, 0xa2, 0x04, 0xc8, 0x01, 0x78]);
        assert_eq!(Hello::from_bytes(&bytes), Ok(hello));
    }

    #[test]
    fn what_follows_the_identifier_is_ignored() {
        let mut bytes = hello().to_bytes();
        bytes.extend(b"more, for those who can read it");
        assert_eq!(Hello::from_bytes(&bytes), Ok(hello()));
    }

    #[test]
    fn a_stranger_is_told_from_a_damaged_hello() {
        assert_eq!(Hello::from_bytes(b""), Err(NotHello::Stranger));
        assert_eq!(
            Hello::from_bytes(b"SSH-2.0-OpenSSH"),
            Err(NotHello::Stranger)
        );
        assert_eq!(Hello::from_bytes(b"\0HTTP"), Err(NotHello::Stranger));
        let bytes = hello().to_bytes();
        for end in 5..bytes.len() {
            assert_eq!(
                Hello::from_bytes(&bytes[..end]),
                Err(NotHello::Damaged),
                "cut at {end}"
            );
        }
        let mut not_text = bytes.clone();
        not_text[7] = 0xff;
        assert_eq!(Hello::from_bytes(&not_text), Err(NotHello::Damaged));
        let mut endless = bytes[..5].to_vec();
        endless.extend([0xff; 12]);
        assert_eq!(Hello::from_bytes(&endless), Err(NotHello::Damaged));
        let mut huge = bytes[..6].to_vec();
        huge.extend([0xff, 0xff, 0x03]);
        assert_eq!(Hello::from_bytes(&huge), Err(NotHello::Damaged));
    }
}
