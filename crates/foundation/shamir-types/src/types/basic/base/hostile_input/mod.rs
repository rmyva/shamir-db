//! Re-exports only (layout rule) — hostile-input test modules for the
//! base58 / `base::decode` grammar lane. `RecordId::from_str` cases moved
//! to src/types/ids/record_id/hostile_input/ so the private error variant
//! can be matched from a descendant module of record_id.rs.

mod base_hostile_tests;
mod prng;
mod record_id_hostile_tests;
mod support;
