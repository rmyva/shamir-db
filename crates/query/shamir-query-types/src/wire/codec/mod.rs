pub mod entry;
pub mod external_enum;
pub mod field_count;
pub mod indexed_keys;
pub mod strict_ids;
pub use entry::{wire_decode, wire_encode, wire_encoded_len};
pub use external_enum::external_enum;
pub use field_count::{indexed_struct_field_count, serialize_indexed_struct};
pub(crate) use indexed_keys::serialize_indexed;
pub use indexed_keys::IndexedKeys;
pub use shamir_wire_derive::WireCodec;
pub use strict_ids::StrictIdsError;
#[cfg(test)]
mod tests;
