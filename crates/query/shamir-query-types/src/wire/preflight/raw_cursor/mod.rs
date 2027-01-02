//! Raw cursor and depth walker over MessagePack bytes: structurally walks a
//! raw body without decoding or allocating payload. This module only
//! re-exports the split sibling implementations (cursor core, storage/
//! template walkers, numeric `FilterValue` envelopes, strict payload
//! grammars).

mod cursor;
mod filter_value;
mod grammar;
mod storage;

pub(in crate::wire::preflight) use cursor::{
    read_frame, read_unsigned_id, skip_value_at_depth, Frame, RawCursor,
};
pub use cursor::{
    walk_raw_body, walk_raw_request_body, RawCursorError, MAX_RAW_WIRE_DEPTH, MAX_REQUEST_VALUES,
};
pub(in crate::wire::preflight) use filter_value::walk_filter_value;
#[cfg(test)]
pub(in crate::wire::preflight) use storage::{reset_seen_linear_scans, seen_linear_scans};
pub(crate) use storage::{walk_storage_value, walk_template_storage_value};
