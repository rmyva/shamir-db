pub mod entry;
pub mod external_enum;
pub mod field_count;
pub mod indexed_keys;
pub mod strict_ids;
pub use entry::{is_wire_mode, wire_decode, wire_encode, with_named_mode};
pub use external_enum::external_enum;
pub use field_count::{indexed_struct_field_count, serialize_indexed_struct};
pub(crate) use indexed_keys::serialize_indexed;
pub use indexed_keys::IndexedKeys;
pub use shamir_wire_derive::WireCodec;
pub use strict_ids::StrictIdsError;
#[cfg(test)]
mod tests;
