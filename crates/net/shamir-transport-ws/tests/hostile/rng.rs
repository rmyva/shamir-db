//! Deterministic xorshift64* PRNG with fixed seeds for the hostile-input suite.

/// Fixed seed for mutation families (deterministic across runs).
pub const MUTATION_SEED: u64 = 0x2132_4FC6_BCDD_8ED1;
/// Fixed seed for pseudo-random byte strings.
pub const RANDOM_SEED: u64 = 0x624F_81B1_B7D0_6174;

/// xorshift64* PRNG (test-only, std, deterministic).
pub struct Xorshift(u64);

impl Xorshift {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    #[must_use]
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Pseudo-random byte string of the requested length.
    #[must_use]
    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next_u64() >> 24) as u8).collect()
    }
}
