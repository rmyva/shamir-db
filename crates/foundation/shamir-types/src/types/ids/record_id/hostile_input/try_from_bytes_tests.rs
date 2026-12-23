//! Hostile-input tests for `RecordId::try_from_bytes`
//! (src/types/ids/record_id.rs:139-142): the raw fixed-size conversion.
//! Each watchdog case performs exactly one `try_from_bytes` invocation;
//! there is no text parsing in this module.

use crate::types::record_id::RecordId;

use super::prng::XorShift64Star;
use super::support::{input_hex, run_case};

/// Deterministic 16-byte corpus from a fixed xorshift seed through
/// `RecordId::try_from_bytes`; never uses random-tail producers.
fn corpus_bytes() -> Vec<[u8; 16]> {
    let mut rng = XorShift64Star::new(0x2164_B775_0000_0010);
    (0..4)
        .map(|_| {
            let mut bytes = [0u8; 16];
            for slot in bytes.iter_mut() {
                *slot = (rng.next_u64() & 0xff) as u8;
            }
            bytes
        })
        .collect()
}

/// One producer-generated control (`from_ts_seq` random tail) as an extra
/// independent control only; it never feeds any corpus.
fn producer_control_bytes() -> [u8; 16] {
    *RecordId::from_ts_seq(1_769_817_600_000_000, 1).as_bytes()
}

#[test]
fn try_from_bytes_refuses_every_length_other_than_16() {
    let mut seeds = corpus_bytes();
    seeds.push(producer_control_bytes());
    for (seed_index, raw) in seeds.iter().enumerate() {
        for len in 0usize..=32usize {
            let mut bytes = Vec::with_capacity(32);
            bytes.extend_from_slice(raw);
            // Filler bytes are cycled from the fixed seed itself.
            while bytes.len() < len {
                bytes.push(raw[bytes.len() % 16]);
            }
            bytes.truncate(len);
            let owned = bytes;
            let raw = *raw;
            let diag = input_hex(&owned);
            let name = format!("try_from_bytes_seed_{seed_index}_len_{len}");
            run_case(&name, diag, move || {
                let parsed = RecordId::try_from_bytes(&owned);
                if len == 16 {
                    let id = parsed.expect("16-byte seed must parse (returned None)");
                    assert_eq!(id.as_bytes(), &raw, "16-byte slice must round-trip");
                } else {
                    assert!(
                        parsed.is_none(),
                        "length {len} must be refused by try_from_bytes"
                    );
                }
                Ok(())
            });
        }
    }
}

#[test]
fn try_from_bytes_single_byte_mutations() {
    // For every fixed corpus seed, every offset and the replacement bytes
    // 00, ff, 7f, 80 (skipped when equal to the original), the parser must
    // return SOME carrying EXACTLY the mutated 16 bytes. Case names carry
    // seed index, offset and replacement byte.
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    for (seed_index, raw) in corpus_bytes().iter().enumerate() {
        for offset in 0usize..16 {
            for &b in &REPLACEMENTS {
                if raw[offset] == b {
                    continue; // no-op flips are forbidden
                }
                let mut mutated = *raw;
                mutated[offset] = b;
                let diag = input_hex(&mutated);
                let name = format!("try_from_bytes_seed_{seed_index}_off_{offset}_byte_{b:02x}");
                run_case(&name, diag, move || {
                    let parsed = RecordId::try_from_bytes(&mutated);
                    let id = parsed.expect("16-byte mutated slice must parse (returned None)");
                    assert_eq!(
                        id.as_bytes(),
                        &mutated,
                        "offset {offset} replacement {b:#04x}: value is not the mutated input"
                    );
                    Ok(())
                });
            }
        }
    }
}
