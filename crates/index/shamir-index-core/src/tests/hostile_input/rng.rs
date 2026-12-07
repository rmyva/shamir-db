//! Deterministic xorshift PRNG for hostile-input cases (std-only).
//! Fixed seeds live in the individual test files; `Xorshift64Star` is
//! the only randomness source in this suite, so every run is
//! reproducible byte-for-byte.

/// xorshift64\* (Lemire variant). Never used to seed inputs directly —
/// base inputs always come from this crate's real encoders/writers;
/// the PRNG only generates mutation picking and wholly synthetic
/// random blobs for the typed-refusal matrices.
pub struct Xorshift64Star {
    state: u64,
}

impl Xorshift64Star {
    /// New generator from a fixed (nonzero) seed.
    pub fn new(seed: u64) -> Self {
        debug_assert_ne!(seed, 0);
        Self { state: seed }
    }

    /// Next raw 64-bit value.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Fill `out` deterministically.
    pub fn fill_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let v = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }

    /// Random length in `0..=max`.
    pub fn next_len(&mut self, max: usize) -> usize {
        (self.next_u64() as usize) % (max + 1)
    }
}

/// Fixed suite seeds (documented here so runs are reproducible).
pub const SEED_PERSISTENCE_RANDOM: u64 = 0x2156_0001_DEAD_0001;
pub const SEED_TOMBSTONE_RANDOM: u64 = 0x2156_0002_DEAD_0002;
pub const SEED_OPTIONS_RANDOM: u64 = 0x2156_0003_DEAD_0003;
