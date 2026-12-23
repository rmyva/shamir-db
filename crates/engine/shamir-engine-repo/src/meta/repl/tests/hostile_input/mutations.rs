//! Structured mutations of producer-made seed bytes (property 3): prefixes,
//! single-byte replacements, generation rewrites, random strings.

use crate::meta::repl::tests::hostile_input::prng::Xorshift64;
use crate::meta::{MetaEnvelope, ENVELOPE_MAGIC, ENVELOPE_VERSION};
use crate::record_blob;
use serde::Serialize;

const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Canonical producer: the crate's own versioned payload under a FIXED
/// envelope timestamp, so two encodes of the same value are byte-identical.
pub fn envelope_of<T>(value: &T) -> Vec<u8>
where
    T: Serialize,
{
    constrain_generation(record_blob::GENERATION, value)
}

/// [`envelope_of`] with the generation byte forced to `generation`: the real
/// Postcard payload, so only the generation differs from a current record.
pub fn envelope_with_generation<T>(generation: u8, value: &T) -> Vec<u8>
where
    T: Serialize,
{
    constrain_generation(generation, value)
}

fn constrain_generation<T>(generation: u8, value: &T) -> Vec<u8>
where
    T: Serialize,
{
    let mut payload = record_blob::encode_payload(value).expect("payload encode");
    payload[0] = generation;
    MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 0,
        payload,
    }
    .encode()
    .expect("envelope encode")
}

/// The retired envelope generation: the magic every pre-migration record
/// began with. A record still carrying it is a typed old-format refusal, never
/// a decode attempt (design `bincode-to-postcard.md` §3).
pub const RETIRED_ENVELOPE_MAGIC: [u8; 4] = *b"SDB2";

/// A record in the retired envelope generation: the retired magic, payload
/// version `1` and timestamp `0` over `body`, with NO outer generation byte
/// (the retired shape had none).
///
/// The typed encoder that wrote these files no longer exists in the tree, so
/// `body` is pinned by the caller rather than produced. Dispatch is on the
/// magic alone — the structural fact every real old file carries — so that
/// header, not the body, is what the refusal cases exercise.
pub fn retired_envelope_record(body: &[u8]) -> Vec<u8> {
    // magic (4) + payload version u16 (2) + written_at_nanos u64 (8).
    let mut bytes = Vec::with_capacity(14 + body.len());
    bytes.extend_from_slice(&RETIRED_ENVELOPE_MAGIC);
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(body);
    bytes
}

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
