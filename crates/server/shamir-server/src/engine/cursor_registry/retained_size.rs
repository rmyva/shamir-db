//! Bound on a parsed request the server keeps after answering it.

use serde::Serialize;
use shamir_query_types::wire::codec::wire_encode;

/// Most encoded bytes of a cursor's query or of one subscription.
pub(crate) const MAX_RETAINED_QUERY_BYTES: usize = 256 * 1024;

/// Whether `value` takes at most `limit` bytes on the wire.
pub(crate) fn fits<T: Serialize>(value: &T, limit: usize) -> bool {
    wire_encode(value).is_ok_and(|bytes| bytes.len() <= limit)
}
