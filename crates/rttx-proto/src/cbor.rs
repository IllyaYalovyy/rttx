//! The encoding of messages and of stored state, and the rules by which
//! both grow.
//!
//! Values are written as [CBOR](https://cbor.io) the way `minicbor`'s
//! derive does it, which follows Protocol Buffers: nothing is named on the
//! wire, every field and every variant has a number, and that number is
//! what the value is known by for good.
//!
//! A build reads what an older build wrote, and what a newer one wrote,
//! because every change keeps to these rules:
//!
//! 1. **A number means one thing for ever.** The number of a field or of a
//!    variant is never given to something else, also not after the field
//!    or variant is gone.
//! 2. **Structs are maps** (`#[cbor(map)]`). A reader skips the entries it
//!    does not know, so a new field troubles nobody.
//! 3. **A new field can be missing.** It is an `Option` or is marked
//!    `#[cbor(default)]`: what an older build wrote does not have it. Only
//!    what a value cannot be without, such as the identifier of a pane, is
//!    read without a default, and such a field stays for ever.
//! 4. **A field never changes its meaning or its type.** A number keeps
//!    its range. What has to change gets a new field next to the old one.
//! 5. **An enum may get new variants**, and so every reader has to live
//!    with one it does not know. A field that holds an enum is therefore
//!    either an `Option`, which reads an unknown variant as none, or read
//!    with [`open`], which reads it as the enum's default. Where neither
//!    is wanted, the unknown variant makes the whole value unknown:
//!    [`from_slice`] gives `None`, and whoever asked ignores the message.
//!    That is right for input: a key an older server does not know must
//!    not be taken for another key.
//! 6. **Enums are not held in lists or tuples.** An unknown variant there
//!    could only make the whole value unknown.
//!
//! The tests hold the code to them from both sides. Bytes that a released
//! build wrote are kept in the tests and have to be read as they were for
//! ever. And every sample is also read the way a newer build might write
//! it, by [`future::with_new_fields`] and [`future::with_new_variants`].

use minicbor::decode::Error as DecodeError;
use minicbor::{Decode, Decoder, Encode};
use uuid::Uuid;

/// Why a value could not be written or read.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The value cannot be written.
    #[error("cannot be written: {0}")]
    Unwritable(String),
    /// The bytes are not the value expected.
    #[error("{0}")]
    Malformed(String),
}

/// Writes a value.
///
/// # Errors
/// Fails if the value cannot be written, which no type of this crate does.
pub fn to_vec<T: Encode<()>>(value: &T) -> Result<Vec<u8>, Error> {
    minicbor::to_vec(value).map_err(|error| Error::Unwritable(error.to_string()))
}

/// Reads a value that fills `bytes`.
///
/// `None` says that a newer build wrote a kind of value this one does not
/// know: see the rules of the [module](self).
///
/// # Errors
/// Fails if the bytes are not a value of the type, or more than one.
pub fn from_slice<T: for<'b> Decode<'b, ()>>(bytes: &[u8]) -> Result<Option<T>, Error> {
    let mut decoder = Decoder::new(bytes);
    match decoder.decode::<T>() {
        Ok(value) if decoder.position() == bytes.len() => Ok(Some(value)),
        Ok(_) => Err(Error::Malformed(format!(
            "{} bytes follow the value",
            bytes.len() - decoder.position()
        ))),
        Err(error) if error.is_unknown_variant() => Ok(None),
        Err(error) => Err(Error::Malformed(error.to_string())),
    }
}

/// Reads a field that holds an enum: a variant this build does not know
/// reads as the default. For `#[cbor(decode_with = "…")]`.
///
/// # Errors
/// Fails as reading the value itself does, except for an unknown variant.
pub fn open<'b, C, T>(decoder: &mut Decoder<'b>, context: &mut C) -> Result<T, DecodeError>
where
    T: Decode<'b, C> + Default,
{
    let start = decoder.position();
    match T::decode(decoder, context) {
        Err(error) if error.is_unknown_variant() => {
            decoder.set_position(start);
            decoder.skip()?;
            Ok(T::default())
        }
        other => other,
    }
}

/// Whether a field has the value it would be read with if it were missing,
/// and so need not be written. For `#[cbor(skip_if = "…")]`.
pub fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Writes and reads an identifier as its sixteen bytes.
pub mod uuid_bytes {
    use minicbor::encode::{Error, Write};
    use minicbor::{Decoder, Encoder};

    use super::{DecodeError, Uuid};

    /// Writes the identifier.
    ///
    /// # Errors
    /// Fails if the writer does.
    pub fn encode<C, W: Write>(
        uuid: &Uuid,
        encoder: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), Error<W::Error>> {
        encoder.bytes(uuid.as_bytes())?.ok()
    }

    /// Reads the identifier.
    ///
    /// # Errors
    /// Fails if the next value is not sixteen bytes.
    pub fn decode<C>(decoder: &mut Decoder<'_>, _: &mut C) -> Result<Uuid, DecodeError> {
        let at = decoder.position();
        Uuid::from_slice(decoder.bytes()?)
            .map_err(|_| DecodeError::message("an identifier has sixteen bytes").at(at))
    }
}

/// Implements the encoding of a set of flags as a number. Flags a newer
/// build added are dropped when read.
macro_rules! flags_as_number {
    ($name:ty) => {
        impl<C> minicbor::Encode<C> for $name {
            fn encode<W: minicbor::encode::Write>(
                &self,
                encoder: &mut minicbor::Encoder<W>,
                _: &mut C,
            ) -> Result<(), minicbor::encode::Error<W::Error>> {
                encoder.u64(u64::from(self.bits()))?.ok()
            }
        }

        impl<'b, C> minicbor::Decode<'b, C> for $name {
            fn decode(
                decoder: &mut minicbor::Decoder<'b>,
                _: &mut C,
            ) -> Result<Self, minicbor::decode::Error> {
                let all = <$name>::all().bits();
                let known = decoder.u64()? & u64::from(all);
                Ok(<$name>::from_bits_truncate(known.try_into().unwrap_or(all)))
            }
        }
    };
}
pub(crate) use flags_as_number;

/// Values as a newer build might write them, to test that this one reads
/// them.
pub mod future {
    use minicbor::data::Type;
    use minicbor::{Decoder, Encoder};

    /// A variant number that no enum has.
    const NEW_VARIANT: u16 = 60_000;
    /// A field number that no struct has.
    const NEW_FIELD: u16 = 60_001;

    /// Where the parts of a value are.
    enum Part {
        /// A map with this many entries, and where its first entry starts.
        Map(u64, usize),
        /// A number that ends here.
        Number(usize),
        /// A number that ends here and is the first element of an array of
        /// two: the way an enum is written.
        Variant(usize),
    }

    fn parts(bytes: &[u8]) -> Vec<(usize, Part)> {
        let mut found = Vec::new();
        let mut decoder = Decoder::new(bytes);
        let mut variant = None;
        while decoder.position() < bytes.len() {
            let at = decoder.position();
            let Ok(kind) = decoder.datatype() else { break };
            let read = match kind {
                Type::Map => decoder.map().map(|entries| {
                    if let Some(entries) = entries {
                        found.push((at, Part::Map(entries, decoder.position())));
                    }
                }),
                Type::Array => decoder.array().map(|elements| {
                    variant = (elements == Some(2)).then_some(decoder.position());
                }),
                Type::U8 | Type::U16 | Type::U32 | Type::U64 => decoder.u64().map(|_| {
                    if variant == Some(at) {
                        found.push((at, Part::Variant(decoder.position())));
                    }
                    found.push((at, Part::Number(decoder.position())));
                }),
                Type::Tag => decoder.tag().map(|_| ()),
                _ => decoder.skip(),
            };
            if read.is_err() {
                break;
            }
        }
        found
    }

    fn written(write: impl FnOnce(&mut Encoder<&mut Vec<u8>>)) -> Vec<u8> {
        let mut bytes = Vec::new();
        write(&mut Encoder::new(&mut bytes));
        bytes
    }

    /// The value once for each struct in it, that struct having a field
    /// this build does not know. Each has to read as the value itself.
    #[must_use]
    pub fn with_new_fields(bytes: &[u8]) -> Vec<Vec<u8>> {
        parts(bytes)
            .into_iter()
            .filter_map(|(at, part)| match part {
                Part::Map(entries, first) => Some((at, entries, first)),
                Part::Number(_) | Part::Variant(_) => None,
            })
            .map(|(at, entries, first)| {
                let mut changed = bytes[..at].to_vec();
                changed.extend(written(|encoder| {
                    // A field that is itself a struct with an enum in it.
                    let _ = encoder
                        .map(entries + 1)
                        .and_then(|encoder| encoder.u16(NEW_FIELD))
                        .and_then(|encoder| encoder.map(1))
                        .and_then(|encoder| encoder.u8(0))
                        .and_then(|encoder| encoder.array(2))
                        .and_then(|encoder| encoder.u8(1))
                        .and_then(|encoder| encoder.str("new"));
                }));
                changed.extend(&bytes[first..]);
                changed
            })
            .collect()
    }

    /// The value once for each enum in it, that enum being a variant this
    /// build does not know. None may fail to read.
    ///
    /// A pair that starts with a number looks like an enum and is changed
    /// too, which is harmless as long as the number may be large.
    #[must_use]
    pub fn with_new_variants(bytes: &[u8]) -> Vec<Vec<u8>> {
        parts(bytes)
            .into_iter()
            .filter_map(|(at, part)| match part {
                Part::Variant(end) => Some(with_number(bytes, at, end, NEW_VARIANT.into())),
                Part::Map(..) | Part::Number(_) => None,
            })
            .collect()
    }

    /// The value once for each number in it, that number being another one.
    ///
    /// Many will not read, when the number is out of the range of its
    /// field. What does read is what a damaged file or a careless peer may
    /// hold, and must be lived with.
    #[must_use]
    pub fn with_other_numbers(bytes: &[u8], number: u64) -> Vec<Vec<u8>> {
        parts(bytes)
            .into_iter()
            .filter_map(|(at, part)| match part {
                Part::Number(end) => Some(with_number(bytes, at, end, number)),
                Part::Map(..) | Part::Variant(_) => None,
            })
            .collect()
    }

    fn with_number(bytes: &[u8], at: usize, end: usize, number: u64) -> Vec<u8> {
        let mut changed = bytes[..at].to_vec();
        changed.extend(written(|encoder| {
            let _ = encoder.u64(number);
        }));
        changed.extend(&bytes[end..]);
        changed
    }
}

#[cfg(test)]
mod tests {
    use minicbor::{Decode, Encode};
    use pretty_assertions::assert_eq;

    use super::*;

    #[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
    #[cbor(map)]
    enum Shape {
        #[default]
        #[n(0)]
        Round,
        #[n(1)]
        Square {
            #[n(0)]
            side: u8,
        },
    }

    #[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
    #[cbor(map)]
    struct Thing {
        #[n(0)]
        id: u8,
        #[n(1)]
        #[cbor(default, skip_if = "is_default", decode_with = "open")]
        shape: Shape,
        #[n(2)]
        other: Option<Shape>,
        #[n(3)]
        #[cbor(default, skip_if = "is_default")]
        name: String,
    }

    fn thing() -> Thing {
        Thing {
            id: 7,
            shape: Shape::Square { side: 2 },
            other: Some(Shape::Round),
            name: "box".to_owned(),
        }
    }

    #[test]
    fn a_value_is_read_as_it_was_written() {
        let bytes = to_vec(&thing()).unwrap();
        assert_eq!(from_slice::<Thing>(&bytes).unwrap(), Some(thing()));
    }

    #[test]
    fn what_has_its_default_is_not_written_and_what_is_missing_reads_as_it() {
        let plain = Thing {
            id: 7,
            shape: Shape::Round,
            other: None,
            name: String::new(),
        };
        let bytes = to_vec(&plain).unwrap();
        assert_eq!(bytes, [0xa1, 0x00, 0x07]);
        assert_eq!(from_slice::<Thing>(&bytes).unwrap(), Some(plain));
    }

    #[test]
    fn a_field_that_cannot_be_missing_is_missed() {
        let error = from_slice::<Thing>(&[0xa0]).unwrap_err();
        assert!(matches!(error, Error::Malformed(_)), "{error}");
    }

    #[test]
    fn fields_of_a_newer_build_are_skipped() {
        let bytes = to_vec(&thing()).unwrap();
        let newer = future::with_new_fields(&bytes);
        assert_eq!(newer.len(), 3, "the thing and its two squares");
        for bytes in newer {
            assert_eq!(from_slice::<Thing>(&bytes).unwrap(), Some(thing()));
        }
    }

    #[test]
    fn a_variant_of_a_newer_build_reads_as_the_default_or_as_none() {
        let bytes = to_vec(&thing()).unwrap();
        let read: Vec<_> = future::with_new_variants(&bytes)
            .iter()
            .map(|bytes| from_slice::<Thing>(bytes).unwrap().unwrap())
            .collect();
        assert_eq!(
            read,
            [
                Thing {
                    shape: Shape::Round,
                    ..thing()
                },
                Thing {
                    other: None,
                    ..thing()
                },
            ]
        );
    }

    #[test]
    fn a_value_that_is_itself_a_variant_of_a_newer_build_is_unknown() {
        let bytes = to_vec(&Shape::Round).unwrap();
        let newer = future::with_new_variants(&bytes);
        assert_eq!(newer.len(), 1);
        assert_eq!(from_slice::<Shape>(&newer[0]).unwrap(), None);
    }

    #[test]
    fn every_number_of_a_value_can_be_made_another() {
        let bytes = to_vec(&thing()).unwrap();
        let read: Vec<_> = future::with_other_numbers(&bytes, 200)
            .iter()
            .map(|bytes| from_slice::<Thing>(bytes).ok().flatten())
            .collect();
        // The keys of the maps and the numbers of the variants are numbers
        // too: most changes give something that is no thing.
        assert!(read.contains(&Some(Thing { id: 200, ..thing() })));
        assert!(read.contains(&Some(Thing {
            shape: Shape::Square { side: 200 },
            ..thing()
        })));
        assert!(read.contains(&None));
        assert_eq!(read.len(), 9);
    }

    #[test]
    fn bytes_after_the_value_are_an_error() {
        let mut bytes = to_vec(&thing()).unwrap();
        bytes.push(0);
        let error = from_slice::<Thing>(&bytes).unwrap_err();
        assert_eq!(error.to_string(), "1 bytes follow the value");
    }

    #[test]
    fn an_identifier_is_sixteen_bytes() {
        #[derive(Debug, PartialEq, Eq, Encode, Decode)]
        #[cbor(map)]
        struct Named {
            #[n(0)]
            #[cbor(with = "uuid_bytes")]
            id: Uuid,
        }
        let named = Named {
            id: Uuid::from_bytes([7; 16]),
        };
        let bytes = to_vec(&named).unwrap();
        assert_eq!(bytes.len(), 3 + 16);
        assert_eq!(from_slice::<Named>(&bytes).unwrap(), Some(named));
        let short = [0xa1, 0x00, 0x42, 7, 7];
        assert!(from_slice::<Named>(&short).is_err());
    }
}
