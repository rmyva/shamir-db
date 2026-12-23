//! Re-exports for the hostile-input tests of the
//! `pub(super) index_options` decoders. These live inside
//! `model::meta::tests` (not the crate-level `tests` folder) because
//! `index_options::{decode, write}` are `pub(super)` — widening their
//! visibility just for tests is out of scope for #2156.

pub mod index_options_hostile_tests;
pub mod meta_envelope_hostile_tests;
