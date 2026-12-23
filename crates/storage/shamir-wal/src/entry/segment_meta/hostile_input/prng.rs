//! Deterministic xorshift64* PRNG with fixed seeds (test-only).
//!
//! Never seeded from the OS: the corpus must be reproducible.

pub(crate) struct Xorshift(u64);

impl Xorshift {
    pub(crate) const fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(crate) fn pseudo_bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next_u64() as u8).collect()
    }
}

/// Hex of at most the first 128 bytes, for failure diagnostics.
pub(crate) fn hex_head(input: &[u8]) -> String {
    let head: Vec<String> = input
        .iter()
        .take(128)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let suffix = if input.len() > 128 {
        format!(" (+{} bytes)", input.len() - 128)
    } else {
        String::new()
    };
    format!("{}{suffix}", head.join(""))
}
