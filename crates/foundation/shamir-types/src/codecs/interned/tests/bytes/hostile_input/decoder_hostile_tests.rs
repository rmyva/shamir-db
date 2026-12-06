//! Hostile-input properties for the interned MessagePack record reader
//! (`msgpack_to_inner`) and the storage `InnerValue::from_bytes` read path:
//! typed refusal, no panic, no hang, bounded allocation, round trip.

use super::harness::{hex_prefix, run_case, run_case_at, Mutation};
use super::mutators::{
    byte_replacements, inflated_cases, nested_arrays, proper_prefixes, random_strings,
};
use super::seeds::corpus;
use crate::codecs::interned::{inner_to_msgpack, msgpack_to_inner};
use crate::core::interner::Interner;
use crate::record_view::MAX_MSGPACK_DEPTH;
use crate::types::value::InnerValue;

/// Pseudo-random byte strings per seed (tuned for ~5 s debug total).
const RANDOM_CASES_PER_SEED: usize = 64;

fn decode_ok(interner: &Interner, bytes: &[u8]) -> bool {
    msgpack_to_inner(interner, bytes).is_ok()
}

#[test]
fn hostile_prefixes_refuse_or_decode() {
    let corpus = corpus();
    for seed in &corpus.seeds {
        for prefix in proper_prefixes(&seed.bytes) {
            let interner = Interner::new();
            let name = format!("prefix:{}:{}", seed.name, prefix.len());
            run_case(&name, &prefix, |b| {
                let _ = decode_ok(&interner, b);
            });
        }
    }
}

#[test]
fn hostile_byte_replacements_refuse_or_decode() {
    let corpus = corpus();
    for seed in &corpus.seeds {
        for (offset, byte, mutated) in byte_replacements(&seed.bytes) {
            let interner = Interner::new();
            let name = format!("replace:{}:{offset}:{byte:02x}", seed.name);
            run_case_at(&name, &mutated, Some(Mutation { offset, byte }), |b| {
                let _ = decode_ok(&interner, b);
            });
        }
    }
}

#[test]
fn hostile_random_inputs_refuse_or_decode() {
    let corpus = corpus();
    for seed in &corpus.seeds {
        for (i, input) in random_strings(0x274_2132 ^ seed.name.len() as u64, RANDOM_CASES_PER_SEED)
            .into_iter()
            .enumerate()
        {
            let interner = Interner::new();
            let name = format!("random:{}:{i}", seed.name);
            run_case(&name, &input, |b| {
                let _ = decode_ok(&interner, b);
            });
        }
    }
}

#[test]
fn hostile_inflated_and_deep_inputs_refuse() {
    let interner = Interner::new();
    for (name, input) in inflated_cases() {
        run_case(name, &input, |b| {
            assert!(
                !decode_ok(&interner, b),
                "case {name} decoded successfully: {}",
                hex_prefix(b)
            );
        });
    }
    for extra in [1usize, 8, MAX_MSGPACK_DEPTH] {
        let input = nested_arrays(MAX_MSGPACK_DEPTH + extra);
        let name = format!("deep_arrays_{}", MAX_MSGPACK_DEPTH + extra);
        run_case(&name, &input, |b| {
            assert!(
                msgpack_to_inner(&interner, b).is_err(),
                "case {name} decoded successfully"
            );
        });
    }
}

#[test]
fn valid_seeds_round_trip() {
    let corpus = corpus();
    for seed in &corpus.seeds {
        // decode(encode(x)) re-encodes to the same canonical bytes.
        let decoded = msgpack_to_inner(&corpus.interner, &seed.bytes).unwrap();
        assert_eq!(
            inner_to_msgpack(&corpus.interner, &decoded).unwrap(),
            seed.bytes,
            "seed {} does not round trip",
            seed.name
        );
        // The re-encoded value equals the source value (encoder canonical).
        let re_encoded = inner_to_msgpack(&corpus.interner, &decoded).unwrap();
        let canonical = inner_to_msgpack(&corpus.interner, &seed.value).unwrap();
        assert_eq!(re_encoded, canonical, "seed {} value changed", seed.name);
    }
}

/// Storage read path (`InnerValue::from_bytes`, rmp_serde — NOT the custom
/// decoder): the same hostile corpus must refuse or decode without panicking,
/// hanging or over-allocating.
#[test]
fn hostile_inputs_from_bytes_refuse_or_decode() {
    let corpus = corpus();
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, input) in inflated_cases() {
        cases.push((name.to_string(), input));
    }
    for seed in &corpus.seeds {
        for (i, input) in random_strings(0x5eed_2132, RANDOM_CASES_PER_SEED / 4)
            .into_iter()
            .enumerate()
        {
            cases.push((format!("from_bytes_random:{}:{i}", seed.name), input));
        }
    }
    for (name, input) in cases {
        run_case(&name, &input, |b| {
            let _ = InnerValue::from_bytes(b);
        });
    }
}

/// FINDING: `InnerValue::from_bytes` (value.rs:55) has NO nesting-depth cap —
/// unlike the custom decoder and the lens (both 128). This test stays within
/// stack safety (depth 192) so CI survives, but the unbounded recursion on
/// deeper hostile input is a suspected defect, kept as a finding.
#[test]
fn from_bytes_deep_nesting_uncapped_finding() {
    for depth in [MAX_MSGPACK_DEPTH + 1, 192] {
        let input = nested_arrays(depth);
        let name = format!("from_bytes_deep_{depth}");
        run_case(&name, &input, |b| {
            let _ = InnerValue::from_bytes(b);
        });
    }
}

/// A map32 header declaring exactly one entry above the serde visitor's
/// `SANE_PREALLOC_CAP` (4096, types/value.rs) with no payload must be refused
/// by BOTH readers — never pre-allocated for.
#[test]
fn inflated_count_one_above_sane_prealloc_cap_refuses() {
    let input = inflated_cases()
        .into_iter()
        .find(|(n, _)| *n == "map32_count_4097_above_sane_prealloc_cap")
        .map(|(_, b)| b)
        .unwrap();
    let interner = Interner::new();
    run_case("prealloc_cap+1:msgpack_to_inner", &input, |b| {
        assert!(
            msgpack_to_inner(&interner, b).is_err(),
            "decoder accepted a 4097-entry header with no payload"
        );
    });
    run_case("prealloc_cap+1:from_bytes", &input, |b| {
        assert!(
            InnerValue::from_bytes(b).is_err(),
            "serde visitor accepted a 4097-entry header with no payload"
        );
    });
}
