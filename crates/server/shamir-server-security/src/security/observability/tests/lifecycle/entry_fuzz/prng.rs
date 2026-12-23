//! Deterministic test-only xorshift64* PRNG with fixed seeds.
//!
//! No dependence on wall clock, thread state or environment; the same seed
//! always produces the same byte stream so failures are reproducible.

/// Fixed-seed xorshift64* generator used only by observability entry tests.
pub(crate) struct Xorshift {
    state: u64,
}

impl Xorshift {
    /// Creates a generator from a nonzero fixed seed (zero is folded to one).
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 1 } else { seed },
        }
    }

    /// Produces the next 64 pseudorandom bits.
    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Produces a value in `0..bound`; returns 0 when `bound` is zero.
    pub(crate) fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() % bound as u64) as usize
    }
}
