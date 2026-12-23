//! Test-only deterministic PRNG (xorshift64) with fixed seeds.

/// Fixed seed for pseudo-random hostile inputs of the stamp decoder lane.
pub const STAMP_SEED: u64 = 0x2151_0000_0000_0001;
/// Fixed seed for junk files of the file-entry lane.
pub const JUNK_SEED: u64 = 0x2151_0000_0000_0002;
/// Fixed seed for journal junk.
pub const JOURNAL_SEED: u64 = 0x2151_0000_0000_0003;

pub struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    pub const fn new(seed: u64) -> Self {
        Self { state: seed | 1 }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    pub fn next_byte(&mut self) -> u8 {
        (self.next_u64() >> 56) as u8
    }

    pub fn fill(&mut self, out: &mut [u8]) {
        for slot in out.iter_mut() {
            *slot = self.next_byte();
        }
    }

    pub fn take(&mut self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        self.fill(&mut out);
        out
    }
}
