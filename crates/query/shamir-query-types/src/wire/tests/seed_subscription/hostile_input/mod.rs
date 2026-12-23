//! Hostile-input lane for the root request and response decoders.
//!
//! Placed under `seed_subscription/` (not directly under `wire/tests/`)
//! because the parent folder is already at the 7-direct-entries layout
//! limit; the lane's subjects are the root decoders, not seeds.
pub(crate) mod cases;
pub(crate) mod prng;
pub mod root_decoder_hostile_tests;
pub(crate) mod runner;
pub(crate) mod seeds;
