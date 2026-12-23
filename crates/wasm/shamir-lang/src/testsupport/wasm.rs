//! Assembles the fixed M1 runtime module for host execution tests.
//!
//! The module is deterministic: no static bytes and the default runtime
//! caps, so every host-side test drives the exact same binary.

use crate::testsupport::vectors::KeyContext;

/// The M1 runtime module bytes in the record key context (string map keys):
/// `emit_runtime_module(&[], default caps)`, re-encoded exports `memory` /
/// `shamir_alloc` / `shamir_call`, with the `shamir_host::raise_error`
/// import.
pub fn runtime_module() -> Vec<u8> {
    runtime_module_with_context(KeyContext::Record)
}

/// The M1 runtime module bytes under an explicit map-key grammar context:
/// record (string keys), protocol (unsigned integer keys) or document
/// (canonical `K(F)` BIN keys).
pub fn runtime_module_with_context(context: KeyContext) -> Vec<u8> {
    let key_mode = match context {
        KeyContext::Record => 0,
        KeyContext::Protocol => 1,
        KeyContext::Document => 2,
    };
    crate::back::emit_runtime_module_with_key_mode(&[], crate::RuntimeCaps::default(), key_mode)
        .expect("M1 runtime module emission with default caps")
}
