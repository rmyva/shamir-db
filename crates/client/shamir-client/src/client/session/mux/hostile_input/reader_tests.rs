//! Test-only helpers shared by the mux hostile-input suites: bounded hex
//! diagnostics and a fixed-seed xorshift PRNG.

use std::fmt::Write;

/// Hex-diagnostic for failure messages, at most 128 bytes then an ellipsis.
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes.iter().take(128) {
        let _ = write!(out, "{byte:02x}");
    }
    if bytes.len() > 128 {
        out.push_str("...");
    }
    out
}

/// Fixed-seed xorshift64 so every mutation matrix is deterministic.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}
