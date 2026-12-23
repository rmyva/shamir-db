//! Strict Postcard codec helpers.
//!
//! Companion to [`super::bincode`]: the same `to_bytes` / `from_bytes` shape,
//! but with a version-pinned Postcard encoding and a decoder that refuses more
//! than the raw Postcard API does. Postcard is not self-describing, so a value
//! round-trips only through the exact type that produced the bytes.
//!
//! Encoding facts this module relies on, verified against the published
//! `postcard` 1.2.0 source (`de/mod.rs`, `de/deserializer.rs`, `de/flavors.rs`,
//! `ser/mod.rs`, `ser/serializer.rs`, `varint.rs`, `error.rs`) for
//! `docs/dev-artifacts/design/bincode-to-postcard.md` §2:
//!
//! * integers are LEB128 varints; `u8` is one raw byte, signed types are
//!   zig-zag encoded first, and `usize` is a varint too — never a fixed `u64`
//!   width, so it does not match the old bincode bytes for the same value;
//! * `str`, `bytes`, sequences and maps carry a varint length prefix;
//! * a struct or tuple is its fields back to back with no length prefix, and a
//!   unit / unit struct encodes to zero bytes;
//! * `Option` is one byte (`0` = `None`, `1` = `Some` + payload) and an enum is
//!   its variant index as a varint followed by that variant's payload;
//! * a map is a varint pair count followed by the pairs, so a map whose length
//!   is known up front (`BTreeMap`, `HashMap`, `IndexMap`) serializes fine;
//!   only a `serialize_map(None)` stream is rejected.
//!
//! `postcard::from_bytes` ignores any unused suffix of its input.
//! [`from_bytes`] here decodes with `postcard::take_from_bytes` and refuses a
//! non-empty remainder instead, so truncated, wrong-type and trailing-byte
//! inputs are typed errors rather than silently accepted values.

use bytes::Bytes;
use serde::{de::DeserializeOwned, Serialize};

/// Errors returned by this module's strict Postcard helpers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PostcardError {
    /// The value could not be encoded.
    #[error("Failed to encode data with postcard: {0}")]
    Encode(String),
    /// The input is larger than the caller's decode budget; nothing was decoded.
    #[error("Postcard input of {len} bytes exceeds the {max_bytes}-byte decode cap")]
    TooLarge {
        /// Length of the rejected input.
        len: usize,
        /// The cap the caller supplied.
        max_bytes: usize,
    },
    /// The input ended before the value was complete.
    #[error("Failed to decode postcard data: input truncated")]
    Truncated,
    /// The input is not a valid encoding of the requested type.
    #[error("Failed to decode postcard data: {0}")]
    Decode(String),
    /// The value decoded, but the input carried bytes the value did not consume.
    #[error("Failed to decode postcard data: {remaining} trailing byte(s) after the value")]
    TrailingBytes {
        /// Number of unconsumed bytes.
        remaining: usize,
    },
}

/// Serialize a value to bytes using Postcard.
///
/// ```rust,ignore
/// fn main() -> Result<(), shamir_types::codecs::basic::postcard::PostcardError> {
///     use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes};
///
///     let bytes = to_bytes(&42u32)?;
///     let value: u32 = from_bytes(&bytes, 64)?;
///     assert_eq!(value, 42);
///     Ok(())
/// }
/// ```
pub fn to_bytes<T>(value: &T) -> Result<Bytes, PostcardError>
where
    T: Serialize + ?Sized,
{
    postcard::to_stdvec(value)
        .map(Bytes::from)
        .map_err(|e| PostcardError::Encode(e.to_string()))
}

/// Deserialize bytes to an owned value using Postcard, accepting only a
/// message that is exactly one value.
///
/// Refused, in this order:
///
/// 1. input longer than `max_bytes` — rejected before any decoding
///    ([`PostcardError::TooLarge`]);
/// 2. input that ends mid-value ([`PostcardError::Truncated`]);
/// 3. input that is not a valid encoding of `T` ([`PostcardError::Decode`]);
/// 4. a value that did not consume every byte
///    ([`PostcardError::TrailingBytes`]).
///
/// `max_bytes` bounds the input, not the nesting depth of a recursive `T`: a
/// recursive type still needs its own depth-bounded decoder.
///
/// ```rust,ignore
/// fn main() -> Result<(), shamir_types::codecs::basic::postcard::PostcardError> {
///     use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes};
///
///     let bytes = to_bytes(&vec![1u8, 2, 3])?;
///     let value: Vec<u8> = from_bytes(&bytes, 64)?;
///     assert_eq!(value, vec![1, 2, 3]);
///     // An extra byte is not this value any more.
///     assert!(from_bytes::<Vec<u8>>(&[0x00, 0xFF], 64).is_err());
///     Ok(())
/// }
/// ```
pub fn from_bytes<T>(bytes: &[u8], max_bytes: usize) -> Result<T, PostcardError>
where
    T: DeserializeOwned,
{
    if bytes.len() > max_bytes {
        return Err(PostcardError::TooLarge {
            len: bytes.len(),
            max_bytes,
        });
    }

    let (value, remainder) = postcard::take_from_bytes::<T>(bytes).map_err(map_decode_error)?;

    if !remainder.is_empty() {
        return Err(PostcardError::TrailingBytes {
            remaining: remainder.len(),
        });
    }

    Ok(value)
}

fn map_decode_error(error: postcard::Error) -> PostcardError {
    match error {
        postcard::Error::DeserializeUnexpectedEnd => PostcardError::Truncated,
        other => PostcardError::Decode(other.to_string()),
    }
}
