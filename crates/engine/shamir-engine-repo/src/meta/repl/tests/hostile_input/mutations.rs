//! Structured mutations of producer-made seed bytes (property 3): prefixes,
//! single-byte replacements, header-parsed count inflation, random strings.

use crate::meta::repl::tests::hostile_input::prng::Xorshift64;

const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// The EMPTY prefix (`end == 0`) plus every proper prefix.
pub fn proper_prefixes(bytes: &[u8]) -> Vec<(usize, Vec<u8>)> {
    (0..bytes.len())
        .map(|end| (end, bytes[..end].to_vec()))
        .collect()
}

/// Single-byte replacement at every `stride`-th offset with
/// 00/ff/7f/80; skips flips that do not change the byte.
pub fn byte_replacements(bytes: &[u8], stride: usize) -> Vec<(usize, u8, Vec<u8>)> {
    let stride = stride.max(1);
    let mut out = Vec::new();
    for offset in (0..bytes.len()).step_by(stride) {
        for replacement in REPLACEMENT_BYTES {
            if bytes[offset] == replacement {
                continue;
            }
            let mut mutated = bytes.to_vec();
            mutated[offset] = replacement;
            out.push((offset, replacement, mutated));
        }
    }
    out
}

/// First byte offset where `a` and `b` differ (header-parsed field
/// location: computed from two encoder outputs, never pinned arithmetic).
pub fn first_diff_offset(a: &[u8], b: &[u8]) -> Option<usize> {
    a.iter().zip(b.iter()).position(|(x, y)| x != y)
}

/// Overwrite `width` bytes at `offset` with `value` little-endian.
pub fn rewrite_le(bytes: &[u8], offset: usize, width: usize, value: u64) -> Vec<u8> {
    let mut mutated = bytes.to_vec();
    let encoded = value.to_le_bytes();
    mutated[offset..offset + width].copy_from_slice(&encoded[..width]);
    mutated
}

/// Pseudo-random byte strings from a fixed-seed generator.
pub fn random_strings(seed: u64, count: usize, max_len: usize) -> Vec<Vec<u8>> {
    Xorshift64::new(seed).random_strings(count, max_len)
}
