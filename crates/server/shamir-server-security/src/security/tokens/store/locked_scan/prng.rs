//! Test-only deterministic xorshift64 PRNG local to the locked-scan lane.
//! The sibling helper under `tokens/tests/hostile_input` is private below
//! that `tests` subtree and cannot be reached from `store::locked_scan`,
//! so this lane carries its own copy with the same fixed stream seed.

/// Fixed stream seed for the pseudo-random byte-string cases.
pub(crate) const RANDOM_CASE_SEED: u64 = 0x243F_6A88_85A3_08D3;

/// Deterministic xorshift64 generator (test-only, fixed-seed).
pub(crate) struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    pub(crate) const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Pseudo-random byte string of the given length.
    pub(crate) fn random_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for chunk in out.chunks_mut(8) {
            let value = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&value[..chunk.len()]);
        }
        out
    }
}
