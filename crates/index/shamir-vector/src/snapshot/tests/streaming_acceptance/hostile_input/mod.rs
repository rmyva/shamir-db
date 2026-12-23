//! Re-exports only. Hostile-input decoder tests for the vector snapshot
//! codec (ported from the #2132 fuzz lane, task #2214 round 2).
//!
//! Seeds are produced ONLY by the in-crate writers; shared harness in
//! `support`. Split by topic (each file <= 1000 lines).

mod chunk_and_sidecar;
mod manifest_and_version;
mod mutation_matrices;
mod quant_and_extremes;
mod roundtrip;
mod support;
