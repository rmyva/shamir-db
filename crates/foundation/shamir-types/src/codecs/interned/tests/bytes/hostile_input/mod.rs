//! Hostile-input oracle for the record codec — deterministic tests only,
//! no external fuzz dependency. Re-exports only (CLAUDE.md
//! §test-organisation). Logic lives in siblings.

mod decoder_hostile_tests;
mod harness;
mod mutators;
mod record_view_hostile_tests;
mod seeds;
