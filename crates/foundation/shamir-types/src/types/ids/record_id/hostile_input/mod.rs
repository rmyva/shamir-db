//! Re-exports only (layout rule) — hostile-input test modules for the
//! `RecordId` lane, declared as a child module of `record_id.rs` so the
//! private `RecordIdError(Base58Error)` tuple field can be matched by
//! descendant tests without visibility widening.

mod alloc_oracle_tests;
mod from_str_hostile_tests;
mod prng;
mod support;
mod try_from_bytes_tests;
