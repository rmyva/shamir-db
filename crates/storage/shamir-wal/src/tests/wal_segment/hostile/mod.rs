//! Deterministic hostile-input mutation suites: the decoder / frame reader
//! (`hostile_decoder_tests`) and on-disk recovery
//! (`hostile_replay_tests`, which reuses the decoder suite's helpers).

mod hostile_decoder_tests;
mod hostile_replay_tests;
