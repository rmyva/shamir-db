//! Fixed-seed xorshift64 PRNG (no external crate): every case stream is
//! reproducible from the constant seeds below.

pub struct XorShift64(u64);

impl XorShift64 {
    /// Seed 0 is promoted to 1 (the all-zero state is a fixed point).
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

    pub fn next_byte(&mut self) -> u8 {
        (self.next_u64() >> 24) as u8
    }

    pub fn fill(&mut self, out: &mut [u8]) {
        for slot in out.iter_mut() {
            *slot = self.next_byte();
        }
    }

    /// Deterministic byte string of the requested length.
    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        self.fill(&mut out);
        out
    }
}
