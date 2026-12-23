//! Hostile-input suite, topic: truncation prefixes and per-offset byte
//! mutation matrices (00 / ff / 7f / 80, stride if > 512 bytes) plus the
//! fixed-seed xorshift pseudo-random sample (ported from the #2132 fuzz
//! lane, task #2214 round 2). Harness in `super::support`.

use crate::snapshot::codec::decode_chunk_record;
use crate::snapshot::legacy::{decode_manifest, decode_sidecar};
use crate::snapshot::HNSW_RS_VERSION;

use super::support::{
    empty_chunk, expect_rejected, manifest_bytes, run_case, sidecar_bytes, stride_of,
    valid_vectors, Xorshift, MUTATION_BYTES,
};

// ===========================================================================
// Proper prefixes
// ===========================================================================

#[test]
fn truncated_prefixes_are_rejected() {
    for (name, seed, is_manifest) in [
        ("manifest_prefix", manifest_bytes(), true),
        (
            "sidecar_prefix",
            sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION),
            false,
        ),
        ("chunk_prefix", empty_chunk(), false),
    ] {
        let len = seed.len();
        for k in 0..len {
            let input = &seed[..k];
            let label = format!("{name}_{k}");
            if is_manifest {
                expect_rejected(&label, Some(k), None, input);
            } else {
                run_case(&label, Some(k), None, input, || {
                    if name == "chunk_prefix" {
                        assert!(decode_chunk_record(input).is_err(), "{label} accepted");
                    } else {
                        assert!(decode_sidecar(input).is_err(), "{label} accepted");
                    }
                });
            }
        }
        // Full seed must be accepted.
        run_case(&format!("{name}_full"), None, None, &seed, || {
            if name == "chunk_prefix" {
                assert!(decode_chunk_record(&seed).is_ok());
            } else if name == "manifest_prefix" {
                assert!(decode_manifest(&seed).is_ok());
            } else {
                assert!(decode_sidecar(&seed).is_ok());
            }
        });
        eprintln!("{name}: {len} prefix cases");
    }
}

// ===========================================================================
// Per-offset mutation matrix (00 / ff / 7f / 80), stride if > 512 bytes
// ===========================================================================

#[test]
fn manifest_byte_mutations_never_panic() {
    let seed = manifest_bytes();
    let stride = stride_of(seed.len());
    let mut cases = 0usize;
    for offset in (0..seed.len()).step_by(stride) {
        for byte in MUTATION_BYTES {
            let mut input = seed.clone();
            input[offset] = byte;
            run_case("manifest_mut", Some(offset), Some(byte), &input, || {
                // Ok is acceptable (payload fields carry no checksum); the
                // invariant is: never a panic, never a process abort.
                let _ = decode_manifest(&input);
            });
            cases += 1;
        }
    }
    eprintln!(
        "manifest_byte_mutations: {cases} cases (seed {} bytes)",
        seed.len()
    );
}

#[test]
fn sidecar_byte_mutations_never_panic() {
    let seed = sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION);
    let stride = stride_of(seed.len());
    let mut cases = 0usize;
    for offset in (0..seed.len()).step_by(stride) {
        for byte in MUTATION_BYTES {
            let mut input = seed.clone();
            input[offset] = byte;
            run_case("sidecar_mut", Some(offset), Some(byte), &input, || {
                let _ = decode_sidecar(&input);
            });
            cases += 1;
        }
    }
    eprintln!(
        "sidecar_byte_mutations: {cases} cases (seed {} bytes)",
        seed.len()
    );
}

#[test]
fn chunk_byte_mutations_never_panic() {
    // The chunk header carries crc32 of its body; a mutated crc32/idx/generation
    // byte here only pins that the record decode itself is panic-free.
    // Allocation is bounded by serde's cautious size_hint (4096) plus the
    // `CHUNK_RECORD_MAX_BYTES` pre-decode budget.
    let seed = empty_chunk();
    let stride = stride_of(seed.len());
    let mut cases = 0usize;
    for offset in (0..seed.len()).step_by(stride) {
        for byte in MUTATION_BYTES {
            let mut input = seed.clone();
            input[offset] = byte;
            run_case("chunk_mut", Some(offset), Some(byte), &input, || {
                if let Ok(header) = decode_chunk_record(&input) {
                    let _ = crc32fast::hash(&header.bytes);
                }
            });
            cases += 1;
        }
    }
    eprintln!(
        "chunk_byte_mutations: {cases} cases (seed {} bytes)",
        seed.len()
    );
}

// ===========================================================================
// Fixed-seed xorshift pseudo-random sample
// ===========================================================================

#[test]
fn xorshift_mutation_sample_never_panics() {
    let mut rng = Xorshift(0x0000_2132_5eed_0001u64);
    let mut cases = 0usize;
    for case in 0..96usize {
        let (seed, kind) = match case % 3 {
            0 => (manifest_bytes(), "manifest"),
            1 => (
                sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION),
                "sidecar",
            ),
            _ => (empty_chunk(), "chunk"),
        };
        let mut input = seed.clone();
        let flips = 1 + (rng.next() as usize % 8);
        let mut touched = (0usize, 0u8);
        for _ in 0..flips {
            let offset = rng.next() as usize % input.len();
            let byte = rng.next() as u8;
            input[offset] = byte;
            touched = (offset, byte);
        }
        let label = format!("xorshift_{kind}_{case}");
        run_case(&label, Some(touched.0), Some(touched.1), &input, || {
            if kind == "manifest" {
                let _ = decode_manifest(&input);
            } else if kind == "sidecar" {
                let _ = decode_sidecar(&input);
            } else {
                let _ = decode_chunk_record(&input);
            }
        });
        cases += 1;
    }
    eprintln!("xorshift_mutation_sample: {cases} cases, seed 0x0000_2132_5eed_0001");
}
