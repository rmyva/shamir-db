//! The committed captured OLD named client body and its provenance.
//!
//! # Provenance (how the fixture was produced)
//!
//! `fixtures/captured_named_ping_body.bin` holds exactly the bytes the
//! retired named encoder emitted for `DbRequest::Ping`, the internally
//! tagged `{"op":"ping"}` form:
//!
//! ```text
//! 0x81                              fixmap1
//! 0xa2 0x6f 0x70                    fixstr "op"
//! 0xa4 0x70 0x69 0x6e 0x67          fixstr "ping"
//! ```
//!
//! The crate does not depend on `rmp_serde`, so the loader compares the
//! blob with the matrix's hand-pinned `NAMED_PING` literal (the same
//! bytes, confirmed there against the root-admission test sample in
//! `shamir-query-types`): the blob is the frozen captured body, and any
//! drift of either copy fails right here.
//! Recount (1): 1 + 3 + 5 = 9 bytes. Recount (2): map header 1, key
//! `op` = 1 marker + 2 chars = 3, value `ping` = 1 marker + 4 chars =
//! 5; 1 + 3 + 5 = 9.
//!
//! The file name is STABLE: the later strict-refusal and rollback
//! rehearsal (#2031 groundwork) reuses this exact file unchanged.

use crate::common::NAMED_PING;

/// The captured old named client body, loaded at compile time from the
/// committed fixture file and checked against the pinned named `Ping`
/// bytes (raw wire fixture bodies are the documented protocol / serde
/// round-trip exception to the query-builder rule: this is a captured
/// wire body, never a hand-assembled query).
pub fn captured_named_ping_body() -> &'static [u8] {
    let bytes: &[u8] = include_bytes!("fixtures/captured_named_ping_body.bin");
    assert_eq!(
        bytes, NAMED_PING,
        "captured fixture is the pinned named Ping body"
    );
    bytes
}
