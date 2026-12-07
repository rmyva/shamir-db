//! Hostile manifest mutations against `assess_backup`'s own decode
//! (backup_gate.rs:45): empty input, every proper prefix, every
//! single-byte replacement, inflated declared values, pseudo-random
//! replacements. The seed is the real producer manifest; mutations of it
//! are written back through the harness.

use crate::migrate::backup_gate::BackupEvidence;

use super::seed::{
    assert_accepted_manifest_is_decode_stable, assert_reached_decode, assess_with_manifest,
    decodes_equal_to_seed, gate_fixture, hex_head, XorShift,
};

const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const RANDOM_CASES: usize = 256;
const RANDOM_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// Structural JSON whitespace (space, tab, LF, CR) is interchangeable, so
/// such a swap legitimately decodes equal to the seed.
fn json_whitespace_swap(original: u8, replacement: u8) -> bool {
    let is_ws = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r');
    is_ws(original) && is_ws(replacement)
}

#[test]
fn empty_manifest_input_is_a_typed_refusal() {
    let fixture = gate_fixture();
    let error = assess_with_manifest("empty manifest", &fixture, &[])
        .expect_err("an empty manifest must be refused");
    assert_reached_decode("empty manifest", &error);
}

#[test]
fn every_proper_prefix_of_the_real_manifest_is_a_typed_refusal() {
    let fixture = gate_fixture();
    for end in 0..fixture.manifest_bytes.len() {
        let case = format!("proper prefix of length {end}");
        let bytes = &fixture.manifest_bytes[..end];
        let error = assess_with_manifest(&case, &fixture, bytes)
            .expect_err("a truncated manifest must be refused");
        assert_reached_decode(&case, &error);
    }
}

#[test]
fn every_single_byte_replacement_refuses_or_decodes_differently() {
    let fixture = gate_fixture();
    let len = fixture.manifest_bytes.len();
    // Brief stride rule: above 512 bytes test every 512th offset only.
    let stride: usize = if len > 512 { 512 } else { 1 };
    for offset in (0..len).step_by(stride) {
        for &replacement in &REPLACEMENTS {
            if fixture.manifest_bytes[offset] == replacement {
                continue;
            }
            let mut bytes = fixture.manifest_bytes.clone();
            bytes[offset] = replacement;
            let case = format!("replace offset {offset} with {replacement:#04x}");
            match assess_with_manifest(&case, &fixture, &bytes) {
                Err(error) => assert_reached_decode(&case, &error),
                Ok(evidence) => {
                    assert_accepted_manifest_is_decode_stable(&case, &bytes);
                    assert!(
                        !decodes_equal_to_seed(&fixture, &bytes),
                        "assess accepted a replaced byte that decodes equal to the seed (ignored byte): case {case}; hex head {}",
                        hex_head(&bytes)
                    );
                    assert_eq!(
                        evidence,
                        BackupEvidence { files_checked: 2 },
                        "case {case}; hex head {}",
                        hex_head(&bytes),
                    );
                }
            }
        }
    }
}

#[test]
fn pseudo_random_byte_replacements_refuse_or_decode_differently() {
    let fixture = gate_fixture();
    let len = fixture.manifest_bytes.len();
    let mut prng = XorShift::new(RANDOM_SEED);
    for index in 0..RANDOM_CASES {
        let offset = (prng.next_u64() as usize) % len;
        let replacement = (prng.next_u64() & 0xff) as u8;
        if fixture.manifest_bytes[offset] == replacement {
            continue;
        }
        let mut bytes = fixture.manifest_bytes.clone();
        bytes[offset] = replacement;
        let case = format!("random case {index} offset {offset} byte {replacement:#04x}");
        match assess_with_manifest(&case, &fixture, &bytes) {
            Err(error) => assert_reached_decode(&case, &error),
            Ok(evidence) => {
                assert_accepted_manifest_is_decode_stable(&case, &bytes);
                assert!(
                    json_whitespace_swap(fixture.manifest_bytes[offset], replacement)
                        || !decodes_equal_to_seed(&fixture, &bytes),
                    "assess accepted a replaced byte that decodes equal to the seed (ignored byte): case {case}; hex head {}",
                    hex_head(&bytes)
                );
                assert_eq!(
                    evidence,
                    BackupEvidence { files_checked: 2 },
                    "case {case}; hex head {}",
                    hex_head(&bytes),
                );
            }
        }
    }
}

#[test]
fn inflated_declared_values_refuse_or_decode_differently() {
    let fixture = gate_fixture();

    // created_at_unix_ns rewritten by PARSING the real manifest to u64::MAX.
    let mut future = fixture.seed_manifest.clone();
    future.created_at_unix_ns = u64::MAX as u128;
    let bytes = serde_json::to_vec(&future).expect("encode future manifest");
    let error = assess_with_manifest("created_at u64::MAX", &fixture, &bytes)
        .expect_err("a future manifest timestamp must be refused");
    assert!(
        error.contains("future") || error.contains("freshness"),
        "created_at u64::MAX: {error}"
    );

    // format_version rewritten by parsing to u32::MAX: the gate ignores the
    // version, so the decoded value must differ from the seed.
    let mut version = fixture.seed_manifest.clone();
    version.format_version = u32::MAX;
    let bytes = serde_json::to_vec(&version).expect("encode version manifest");
    let case = "format_version u32::MAX";
    match assess_with_manifest(case, &fixture, &bytes) {
        Err(error) => assert_reached_decode(case, &error),
        Ok(evidence) => {
            assert_accepted_manifest_is_decode_stable(case, &bytes);
            assert!(
                !decodes_equal_to_seed(&fixture, &bytes),
                "ignored format_version change decoded equal to the seed: case {case}; hex head {}",
                hex_head(&bytes)
            );
            assert_eq!(
                evidence,
                BackupEvidence { files_checked: 2 },
                "case {case}; hex head {}",
                hex_head(&bytes),
            );
        }
    }

    // files array inflated by parsing: 20_000 duplicate stamp entries must
    // terminate inside the watchdog and stay a typed outcome.
    let mut inflated = fixture.seed_manifest.clone();
    let entry = inflated
        .files
        .first()
        .expect("producer manifest lists files")
        .clone();
    inflated.files = vec![entry; 20_000];
    let bytes = serde_json::to_vec(&inflated).expect("encode inflated manifest");
    let case = "files array inflated to 20_000 entries";
    match assess_with_manifest(case, &fixture, &bytes) {
        Err(error) => assert_reached_decode(case, &error),
        Ok(evidence) => {
            assert_accepted_manifest_is_decode_stable(case, &bytes);
            assert!(
                !decodes_equal_to_seed(&fixture, &bytes),
                "inflated files array decoded equal to the seed: case {case}; hex head {}",
                hex_head(&bytes)
            );
            assert_eq!(
                evidence,
                BackupEvidence { files_checked: 2 },
                "case {case}; hex head {}",
                hex_head(&bytes),
            );
        }
    }
}
