//! A utility module for base-x encoding, specifically base58btc, using the `base-x` crate.

use crate::types::record_id::MAX_TEXT_LEN;
use thiserror::Error;

const ALPHABET: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

#[derive(Error, Debug, PartialEq, Eq)]
pub enum Base58Error {
    #[error("Invalid base58 string: {0}")]
    DecodeError(String),
    #[error("Invalid decoded length, expected {expected} but got {actual}")]
    InvalidLength { expected: usize, actual: usize },
    #[error("base58 input longer than {max} characters: {actual}")]
    InputTooLong { max: usize, actual: usize },
}

/// Refusal for input over `MAX_TEXT_LEN`, produced WITHOUT decoding. An
/// outside-alphabet character is always reported as `DecodeError` (the
/// alphabet check is linear and cheap); otherwise the input is reported as
/// typed `InputTooLong` with the exact character count (valid base58 text
/// is ASCII, so this equals its byte length).
fn refuse_over_long(s: &str) -> Base58Error {
    if let Some(ch) = s.chars().find(|c| !ALPHABET.contains(*c)) {
        Base58Error::DecodeError(format!("invalid base58 character: {ch:?}"))
    } else {
        Base58Error::InputTooLong {
            max: MAX_TEXT_LEN,
            actual: s.chars().count(),
        }
    }
}

/// Encodes a slice of bytes into a base58 string.
pub fn encode(data: &[u8]) -> String {
    base_x::encode(ALPHABET, data)
}

/// Decodes a base58 string into a vector of bytes.
pub fn decode(s: &str) -> Result<Vec<u8>, Base58Error> {
    if s.len() > MAX_TEXT_LEN {
        return Err(refuse_over_long(s));
    }
    base_x::decode(ALPHABET, s).map_err(|e| Base58Error::DecodeError(e.to_string()))
}

/// Decodes a base58 string into a 16-byte array. The over-length cap is
/// enforced by `decode` before any decoding work.
pub fn decode16(s: &str) -> Result<[u8; 16], Base58Error> {
    let bytes = decode(s)?;
    bytes
        .try_into()
        .map_err(|v: Vec<u8>| Base58Error::InvalidLength {
            expected: 16,
            actual: v.len(),
        })
}

#[cfg(test)]
mod hostile_input;
