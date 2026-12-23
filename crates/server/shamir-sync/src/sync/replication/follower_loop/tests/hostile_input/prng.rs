//! Compact deterministic test-only xorshift64* PRNG (fixed seeds, std only,
//! no new dependency). Fulfilled per the #2158 prompt property 1.

pub(crate) struct Xorshift64Star {
    state: u64,
}

impl Xorshift64Star {
    pub(crate) fn new(seed: u64) -> Self {
        Self { state: seed.max(1) }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(crate) fn next_byte(&mut self) -> u8 {
        (self.next_u64() >> 33) as u8
    }

    pub(crate) fn fill_bytes(&mut self, out: &mut [u8]) {
        for byte in out.iter_mut() {
            *byte = self.next_byte();
        }
    }
}
