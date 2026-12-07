//! Deterministic std-only xorshift64* PRNG for hostile-input lanes.

/// Fixed-seed xorshift64*; never panics, never allocates.
pub(crate) struct XorShift {
    state: u64,
}

impl XorShift {
    /// `seed` must be nonzero; a zero seed is replaced with a fixed constant.
    pub(crate) fn new(seed: u64) -> Self {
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
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform-ish value in `[0, bound)`; `bound` must be nonzero.
    pub(crate) fn below(&mut self, bound: usize) -> usize {
        (self.next_u64() >> 16) as usize % bound
    }

    /// A pseudo-random byte string of length in `[1, max_len]`.
    pub(crate) fn bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = self.below(max_len) + 1;
        (0..len).map(|_| (self.next_u64() & 0xFF) as u8).collect()
    }
}
