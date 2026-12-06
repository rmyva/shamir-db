//! Deterministic mutators: proper prefixes, single-byte replacements,
//! inflated/lying headers, deep nesting and a fixed-seed xorshift PRNG.

/// A fixed-seed xorshift64 PRNG (no external crate).
pub struct XorShift64(u64);

impl XorShift64 {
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
}

/// Every proper prefix of `bytes`.
pub fn proper_prefixes(bytes: &[u8]) -> Vec<Vec<u8>> {
    (1..bytes.len()).map(|n| bytes[..n].to_vec()).collect()
}

/// The four hostile replacement bytes (NUL, all-ones, sign-edge pair).
const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Offsets sampled per oversized seed: above 512 bytes the offsets are
/// strided so roughly this many positions are visited (stride 1 keeps every
/// offset for inputs of 512 bytes or fewer).
const REPLACEMENT_SAMPLE_TARGET: usize = 512;

/// Replacement stride for a seed of `len` bytes: 1 at or below 512 bytes,
/// then `len / 512` so an `N`-byte seed visits about 512 sampled offsets.
fn replacement_stride(len: usize) -> usize {
    if len > 512 {
        (len / REPLACEMENT_SAMPLE_TARGET).max(1)
    } else {
        1
    }
}

/// Replace sampled offsets of `bytes` by each of [`REPLACEMENTS`]. Each case
/// carries its metadata: the mutated offset, the replacement byte and the
/// mutated input. Inputs at or below 512 bytes visit every offset; longer
/// inputs are strided (see [`replacement_stride`]).
pub fn byte_replacements(bytes: &[u8]) -> Vec<(usize, u8, Vec<u8>)> {
    let stride = replacement_stride(bytes.len());
    (0..bytes.len())
        .step_by(stride)
        .flat_map(|i| {
            REPLACEMENTS.iter().map(move |&r| {
                let mut v = bytes.to_vec();
                v[i] = r;
                (i, r, v)
            })
        })
        .collect()
}

/// `n` pseudo-random byte strings, lengths 1..=64, from a fixed seed.
pub fn random_strings(seed: u64, n: usize) -> Vec<Vec<u8>> {
    let mut rng = XorShift64::new(seed);
    (0..n)
        .map(|_| {
            let len = (rng.next_u64() % 64) as usize + 1;
            (0..len).map(|_| rng.next_u64() as u8).collect()
        })
        .collect()
}

/// `depth` nested fixarray(1) headers (0x91) around one fixint leaf (0x01).
pub fn nested_arrays(depth: usize) -> Vec<u8> {
    let mut v = vec![0x91; depth];
    v.push(0x01);
    v
}

/// Crafted hostile headers: (name, bytes). Markers per the MessagePack spec:
/// str32 0xdb, bin8 0xc4, bin32 0xc6, ext8 0xc7, ext16 0xc8, ext32 0xc9,
/// fixext8 0xd7, str8 0xd9, array16 0xdc, array32 0xdd, map16 0xde,
/// map32 0xdf, reserved 0xc1. Counts and lengths are inflated above the
/// remaining payload: maximum width, u32::MAX and zero.
pub fn inflated_cases() -> Vec<(&'static str, Vec<u8>)> {
    const STR32: u8 = 0xdb;
    const BIN8: u8 = 0xc4;
    const BIN32: u8 = 0xc6;
    const EXT8: u8 = 0xc7;
    const EXT16: u8 = 0xc8;
    const EXT32: u8 = 0xc9;
    const FIXEXT8: u8 = 0xd7;
    const STR8: u8 = 0xd9;
    const ARRAY16: u8 = 0xdc;
    const ARRAY32: u8 = 0xdd;
    const MAP16: u8 = 0xde;
    const MAP32: u8 = 0xdf;
    const RESERVED: u8 = 0xc1;
    let u32max = 0xffff_ffffu32.to_be_bytes();
    let u16max = 0xffffu16.to_be_bytes();
    vec![
        ("map32_count_u32max", [[MAP32].as_slice(), &u32max].concat()),
        (
            "array32_count_u32max",
            [[ARRAY32].as_slice(), &u32max].concat(),
        ),
        ("map16_count_max", [[MAP16].as_slice(), &u16max].concat()),
        (
            "array16_count_max",
            [[ARRAY16].as_slice(), &u16max].concat(),
        ),
        (
            "str32_len_u32max",
            [[STR32].as_slice(), &u32max, b"a"].concat(),
        ),
        (
            "bin32_len_u32max",
            [[BIN32].as_slice(), &u32max, b"a"].concat(),
        ),
        ("str8_len_one_missing", [STR8, 0x01].to_vec()),
        ("bin8_len_one_missing", [BIN8, 0x01].to_vec()),
        ("ext8_len_u8max", [EXT8, 0xff, 0x01].to_vec()),
        (
            "ext16_len_u16max",
            [EXT16, u16max[0], u16max[1], 0x01].to_vec(),
        ),
        (
            "ext32_len_u32max",
            [[EXT32].as_slice(), &u32max, &[0x01]].concat(),
        ),
        ("fixext8_truncated", [FIXEXT8, 0x01].to_vec()),
        ("reserved_marker", [RESERVED].to_vec()),
        // One entry above the serde visitor's SANE_PREALLOC_CAP
        // (types/value.rs): a map32 declaring 4097 entries with no payload
        // must be refused, never pre-allocated.
        (
            "map32_count_4097_above_sane_prealloc_cap",
            [[MAP32].as_slice(), &4097u32.to_be_bytes()].concat(),
        ),
    ]
}
