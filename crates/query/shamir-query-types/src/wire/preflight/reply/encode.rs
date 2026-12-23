//! The single outbound reply encoder.

use serde::Serialize;

use crate::wire::codec::wire_encode;

/// A DB reply body could not be encoded.
#[derive(Debug)]
pub struct ReplyEncodeError {
    /// The underlying MessagePack serialization error.
    pub source: rmp_serde::encode::Error,
}

impl core::fmt::Display for ReplyEncodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Must be EXACTLY the inner error text: clients see it via
        // `format!("encode_error: {}", e)` in the handler.
        f.write_str(&self.source.to_string())
    }
}

impl std::error::Error for ReplyEncodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Encode one outbound DB reply body as the numeric [`wire_encode`] bytes.
pub fn encode_reply<T: Serialize + ?Sized>(reply: &T) -> Result<Vec<u8>, ReplyEncodeError> {
    wire_encode(reply).map_err(|source| ReplyEncodeError { source })
}
