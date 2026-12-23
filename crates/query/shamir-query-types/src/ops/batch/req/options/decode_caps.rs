//! Decode-time entry caps for client-keyed collections in
//! [`BatchRequest`](crate::batch::batch_request::BatchRequest).
//!
//! Alias-keyed collections are capped at [`BatchLimits::CEILING`]`
//! .max_queries` (1000) DURING deserialization: the per-member visitors in
//! `batch_request.rs` (member 7 `queries`, member 9 `return_only`, member 13
//! `scopes`) stop at entry 1001, so an over-cap payload fails as a serde
//! error (surfaced by the server as wire code `invalid_request`) instead of
//! materializing an unbounded collection. Applies recursively: nested
//! `SubBatchOp.batch` decodes through the same `Deserialize` impl of
//! `BatchRequest`.
//!
//! Nested-batch note: `BatchOp::deserialize` buffers the entire nested op into
//! a `QueryValue` before typed `SubBatchOp` decoding. Duplicate keys in that
//! intermediate map can collapse, so a typed `BatchRequest` decode is not a
//! trustworthy network boundary. Untrusted request bytes go through
//! [`decode_db_request`](crate::wire::preflight::decode_db_request), whose
//! raw-wire walk checks nested maps before buffering or duplicate collapse.
