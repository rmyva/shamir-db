//! Mutation cases over fixture seeds: every proper prefix, single-byte
//! replacements, and fixed-seed xorshift pseudo-random inputs. Each case is
//! panic-captured and time-guarded by [`runner::run`].

use crate::tests::hostile_input::runner::{admission, run_at, Rng};
use crate::tests::support::{
    append_custom_section, assemble, module, module_with_call_body, module_with_pages,
};
use crate::types::AdmissionPolicy;

const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
/// Seeds above this length use `STRIDE` instead of every offset.
const STRIDE_OVER: usize = 512;
const STRIDE: usize = 8;
const RANDOM_CASES: usize = 40;
const RANDOM_LEN: usize = 64;
const RANDOM_SEED: u64 = 0x243F_6A88_0799_B12D;
const SPLICE_CASES: usize = 8;

/// Block depth one above the documented admission bound (limits.rs:74).
const DEPTH_OVER: usize = 257;

fn deep_seed() -> Vec<u8> {
    let mut body = String::new();
    for _ in 0..DEPTH_OVER {
        body.push_str("(block ");
    }
    for _ in 0..DEPTH_OVER {
        body.push(')');
    }
    module_with_call_body("", &body)
}

fn seeds() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("seed.bare", assemble("(module)")),
        ("seed.contract", module("")),
        ("seed.pages_two", module_with_pages(2)),
        (
            "seed.import",
            module(
                // The exact sanctioned host import: allowlisted pair and ABI
                // (src/sanitizer.rs SANCTIONED_HOST_IMPORTS, six i32 -> i64).
                r#"(import "shamir_host" "call_checked" (func (param i32 i32 i32 i32 i32 i32) (result i64)))"#,
            ),
        ),
        (
            "seed.custom",
            append_custom_section(&module(""), "other.custom", &[7, 8, 9]),
        ),
        ("seed.pages_over", module_with_pages(65_536)),
        ("seed.deep", deep_seed()),
    ]
}

/// Prefix offsets: every proper prefix of every seed, no stride (the brief
/// allows a stride only for single-byte replacements above 512 bytes).
fn all_prefix_offsets(len: usize) -> Vec<usize> {
    (0..len).collect()
}

/// Replacement offsets: every offset for short seeds, strided plus the last
/// one for long seeds (above [`STRIDE_OVER`] bytes).
fn replacement_offsets(len: usize) -> Vec<usize> {
    let step = if len > STRIDE_OVER { STRIDE } else { 1 };
    let mut list: Vec<usize> = (0..len).step_by(step).collect();
    if len > 0 && list.last() != Some(&(len - 1)) {
        list.push(len - 1);
    }
    list
}

#[test]
fn every_proper_prefix_is_guarded() {
    for (name, bytes) in seeds() {
        for offset in all_prefix_offsets(bytes.len()) {
            let case = format!("{name}.prefix.{offset}");
            let omitted = bytes[offset];
            let outcome = run_at(
                &case,
                &bytes[..offset],
                &admission(),
                Some(offset),
                Some(omitted),
            );
            assert!(outcome.is_ok(), "{outcome:?}");
        }
    }
}

#[test]
fn every_single_byte_replacement_is_guarded() {
    for (name, bytes) in seeds() {
        for offset in replacement_offsets(bytes.len()) {
            for replacement in REPLACEMENT_BYTES {
                let case = format!("{name}.replace.{offset}.{replacement:02x}");
                let mut mutated = bytes.clone();
                mutated[offset] = replacement;
                let outcome = run_at(
                    &case,
                    &mutated,
                    &admission(),
                    Some(offset),
                    Some(replacement),
                );
                assert!(outcome.is_ok(), "{outcome:?}");
            }
        }
    }
}

#[test]
fn pseudo_random_inputs_are_guarded() {
    let mut rng = Rng::new(RANDOM_SEED);
    // Random inputs have no failing offset; the named defaults 0/0xff stand
    // in for the diagnostic per the review guidance.
    for index in 0..RANDOM_CASES {
        let input: Vec<u8> = (0..RANDOM_LEN).map(|_| rng.byte()).collect();
        let case = format!("random.{index}");
        let outcome = run_at(&case, &input, &admission(), Some(0), Some(0xff));
        assert!(outcome.is_ok(), "{outcome:?}");
    }
    let all_seeds = seeds();
    for index in 0..SPLICE_CASES {
        let (name, bytes) = &all_seeds[index % all_seeds.len()];
        let mut mutated = bytes.clone();
        let offset = rng.below(mutated.len());
        let byte = rng.byte();
        mutated[offset] = byte;
        let case = format!("splice.{index}.{name}.{offset}");
        let outcome = run_at(&case, &mutated, &admission(), Some(offset), Some(byte));
        assert!(outcome.is_ok(), "{outcome:?}");
    }
}

#[test]
fn a_sample_of_mutations_is_guarded_under_load() {
    // The Load policy skips every numeric cap (including module size), so
    // hostile bytes must still be refused without panic or hang.
    let mut rng = Rng::new(RANDOM_SEED ^ 0xDEAD_BEEF);
    for (index, (name, bytes)) in seeds().into_iter().enumerate() {
        let offset = rng.below(bytes.len());
        let byte = REPLACEMENT_BYTES[index % REPLACEMENT_BYTES.len()];
        let mut mutated = bytes;
        mutated[offset] = byte;
        let case = format!("load.{index}.{name}.{offset}");
        let outcome = run_at(
            &case,
            &mutated,
            &AdmissionPolicy::Load,
            Some(offset),
            Some(byte),
        );
        assert!(outcome.is_ok(), "{outcome:?}");
    }
}
