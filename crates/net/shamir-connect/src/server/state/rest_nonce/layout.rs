//! Wire constants and header encoding helpers for REST session requests.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use crate::common::credential::HolderProof;
use crate::common::error::{Error, Result};
use crate::common::handle::SessionHandle;
use crate::common::time::ns;

/// Proof-wire format version.
pub const REST_REQUEST_PROOF_VERSION: u8 = 1;

/// Length of a REST request nonce in bytes.
pub const REST_NONCE_BYTES: usize = 32;

/// Time-to-live of an outstanding REST nonce.
pub const REST_NONCE_TTL_NS: u64 = 30 * ns::SECOND;

/// Cap on simultaneously outstanding REST nonces per session family.
pub const MAX_OUTSTANDING_REST_NONCES: usize = 32;

/// REST ping endpoint path.
pub const REST_PING_PATH: &str = "/shamir/v1/ping";

/// REST request endpoint path.
pub const REST_REQUEST_PATH: &str = "/shamir/v1/request";

/// REST request body content type.
pub const REST_CONTENT_TYPE: &str = "application/msgpack";

/// `Authorization` scheme for REST session proofs.
pub const REST_AUTH_SCHEME: &str = "ShamirSession";

/// Lowercase `Authorization` header name.
pub const HEADER_AUTHORIZATION: &str = "authorization";

/// One-use REST nonce header name.
pub const HEADER_SHAMIR_REST_NONCE: &str = "x-shamir-rest-nonce";

/// Holder proof header name.
pub const HEADER_SHAMIR_PROOF: &str = "x-shamir-proof";

/// Client request identifier header name.
pub const HEADER_SHAMIR_REQUEST_ID: &str = "x-shamir-request-id";

/// Encode a holder proof as an unpadded URL-safe base64 header value.
pub fn encode_rest_proof_header(proof: &HolderProof) -> String {
    URL_SAFE_NO_PAD.encode(proof.encode())
}

/// Decode a holder proof from a base64 header value.
///
/// Rejects empty values, invalid or non-canonical base64 (padding or
/// whitespace included), and malformed/trailing proof bytes.
pub fn decode_rest_proof_header(value: &str) -> Result<HolderProof> {
    let invalid = || Error::InvalidInput("invalid holder proof header");
    if value.is_empty() {
        return Err(invalid());
    }
    let raw = URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid())?;
    if URL_SAFE_NO_PAD.encode(&raw) != value {
        return Err(invalid());
    }
    HolderProof::decode(&raw).map_err(|_| invalid())
}

/// Encode an `Authorization` header value for `handle`.
pub fn encode_authorization_header(handle: &SessionHandle) -> String {
    let wire = handle.to_wire_string();
    format!("{REST_AUTH_SCHEME} {wire}")
}

/// Decode a `SessionHandle` from an `Authorization` header value.
///
/// Requires the exact [`REST_AUTH_SCHEME`] prefix followed by exactly one
/// ASCII space; rejects empty remainders, any space/tab in the remainder,
/// and non-canonical or malformed handles.
pub fn decode_authorization_header(value: &str) -> Result<SessionHandle> {
    let invalid = || Error::InvalidInput("invalid authorization header");
    let remainder = value
        .strip_prefix(REST_AUTH_SCHEME)
        .and_then(|rest| rest.strip_prefix(' '))
        .ok_or_else(invalid)?;
    if remainder.is_empty() || remainder.bytes().any(|b| b == b' ' || b == b'\t') {
        return Err(invalid());
    }
    SessionHandle::parse_wire(remainder).map_err(|_| invalid())
}

/// Encode a request id as its canonical decimal header value.
pub fn encode_request_id_header(request_id: u32) -> String {
    request_id.to_string()
}

/// Parse a canonical decimal request id header value.
///
/// Rejects empty values, non-ASCII-digit bytes, leading zeros (except a
/// lone `"0"`), and `u32` overflow.
pub fn parse_request_id_header(value: &str) -> Result<u32> {
    let invalid = || Error::InvalidInput("invalid request id header");
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    value.parse::<u32>().map_err(|_| invalid())
}
