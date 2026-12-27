//! STRICT-DECODERS (#2203): the crate's ONE generic strict MessagePack
//! peer-frame decode helper, shared by the connection-scope decoder sites
//! (handshake paths) and the replication follower loop.

use serde::de::DeserializeOwned;
use shamir_connect::common::msgpack_extent;

/// Decode exactly one MessagePack value of type `T` spanning the whole
/// input.
///
/// The bounded, non-allocating, iterative extent scanner
/// (`shamir_connect::common::msgpack_extent::scan`)
/// pre-checks the shape — malformed, truncated, reserved-marker,
/// oversized or over-deep input is refused — then the ORIGINAL borrowed
/// `rmp_serde::from_slice` decodes. `rmp_serde::from_slice` alone stops
/// after the first value and silently ignores appended bytes; this
/// decoder refuses them instead. The error type is unchanged
/// (`rmp_serde::decode::Error`), so each call site's existing refusal
/// flow is preserved; valid single-value bodies behave exactly as
/// before. Soundness of the `DeserializeOwned` bound: every production
/// `T` at the call sites is an owned wire DTO (`Vec<u8>` / `String`
/// fields via `serde_bytes`); `DeserializeOwned` implies
/// for<'de> Deserialize<'de>, so the borrowed `from_slice` reader
/// applies.
///
/// Visibility note: `pub(crate)` is the MINIMUM that still compiles —
/// besides the connection-scope handshake sites, the replication
/// follower loop (`sync/replication/follower_loop/loop_body/run.rs`)
/// imports this helper (module is re-exported `pub(crate)` in
/// `connection/mod.rs` for the same reason).
pub(crate) fn decode_strict<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, rmp_serde::decode::Error> {
    match msgpack_extent::scan(bytes) {
        Some(len) if len == bytes.len() => {}
        Some(_) => {
            return Err(rmp_serde::decode::Error::Syntax(
                "trailing bytes after the value".to_owned(),
            ));
        }
        None => {
            return Err(rmp_serde::decode::Error::Syntax(
                "malformed, truncated, oversized or over-deep value".to_owned(),
            ));
        }
    }
    rmp_serde::from_slice(bytes)
}
