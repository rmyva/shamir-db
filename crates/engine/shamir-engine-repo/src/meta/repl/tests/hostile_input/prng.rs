//! Xorshift64 PRNG with fixed seeds (property 1): deterministic, std-only.

/// Fixed seeds for the hostile-input suites; never changed between runs.
pub const SEED_RECEIPT: u64 = 0x5DB2_0000_0000_0001;
pub const SEED_BOOKMARK: u64 = 0x5DB2_0000_0000_0002;
pub const SEED_ROW: u64 = 0x5DB2_0000_0000_0003;

/// xorshift64*: reproducible non-cryptographic generator.
pub struct Xorshift64(u64);

impl Xorshift64 {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn next_below(&mut self, bound: usize) -> usize {
        (self.next_u64() % bound.max(1) as u64) as usize
    }

    pub fn fill_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let value = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&value[..chunk.len()]);
        }
    }

    /// `count` pseudo-random byte strings of length in `0..=max_len`.
    pub fn random_strings(&mut self, count: usize, max_len: usize) -> Vec<Vec<u8>> {
        (0..count)
            .map(|_| {
                let len = self.next_below(max_len + 1);
                let mut bytes = vec![0u8; len];
                self.fill_bytes(&mut bytes);
                bytes
            })
            .collect()
    }
}
