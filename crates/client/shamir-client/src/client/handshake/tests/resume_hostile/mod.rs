//! Hostile-input tests for the resume wire exchange (task #2174).
//!
//! Targets (untrusted peer, every byte adversary-controlled):
//! - `client/handshake/resume.rs:66` proof-OK decode in `resume_wire_exchange`
//! - `client/handshake/resume.rs:84` OK decode in `resume_wire_exchange`
//! - `client/handshake/resume.rs:185` resume-OK decode in
//!   `resume_wire_exchange_unbound`
//! - `interner_cache/resume/security.rs:81` `read_resume_frame` (own folder).
//!
//! Seeds come only from the crate's own producers (`serialize_resume`,
//! `rmp_serde::to_vec` over serde mirrors of the wire DTOs). Allocation
//! windows are NOT measured here: the single `#[global_allocator]`
//! (`src/tests/auth/allocation_oracle_tests.rs:101`) exposes per-thread
//! counters private to that module and a second allocator is forbidden.
//! Over-cap refusals are asserted structurally and by completion instead.

pub mod exchange_hostile;
mod harness;
pub mod red_trailing;
