//! Decoder emission, split per concern: shared root context (`root.rs`),
//! rejection plumbing (`reject.rs`), leaf payloads (`payload.rs`), container
//! frames (`container.rs`) and context-aware key validation (`keys.rs`).

mod container;
mod keys;
mod payload;
mod reject;
mod root;

// glob re-exports: the FAIL_* rejection-class constants are shared with the
// encoder and the named local/type constants with the codec tests through
// this module, without enumerating every name twice
pub(crate) use reject::*;
pub(crate) use root::*;
