//! Cache operations on [`Client`](crate::Client): the roundtrip glue between
//! the in-memory [`FieldMap`](crate::interner_cache::FieldMap) cache and the
//! server's dictionary control ops 60 (dump) / 61 (touch).
//!
//! Requests are built through the typed builder
//! (`shamir_query_builder::ddl::interner_*`), issued via
//! [`Client::execute`](crate::Client::execute), and answered by the typed
//! reply record 21 (`DictionaryReceipt`) in `QueryResult.records`
//! (field-id-wire §B, dictionary delivery design §§0–3). Any other reply
//! record kind or wrong receipt member is a typed
//! [`ClientError::Protocol`](crate::ClientError::Protocol) naming record 21.
//!
//! Contract: a full dump replaces/refreshes the per-`(db, repo)` `FieldMap`
//! fenced on the dictionary incarnation `Inc` (an `Inc` change discards both
//! directions, §B.7); a delta refresh (op 60 with `since=W` + `Inc` fence)
//! refuses an incarnation mismatch, watermark regression or entries outside
//! the requested interval; a touch (op 61) pairs the minted ids with the
//! names the client SENT in exact request order (count mismatch refused) and
//! caches them sparsely without advancing the completeness watermark `W`.

mod client_ops;
mod receipts;
#[cfg(test)]
mod refs;
mod retire;
pub(crate) mod scoping;

pub(crate) use client_ops::Fenced;
pub(crate) use retire::retired_by;

#[cfg(test)]
pub(crate) use refs::batch_has_refs;

#[cfg(test)]
use crate::interner_cache::naming::{dval_row_map, try_deintern_map};
#[cfg(test)]
use receipts::{apply_dump_to_field_map, apply_touched_pairs, validate_bijection};

#[cfg(test)]
mod hostile_input;
#[cfg(test)]
#[path = "../../tests/interner/ops_tests.rs"]
mod tests;
