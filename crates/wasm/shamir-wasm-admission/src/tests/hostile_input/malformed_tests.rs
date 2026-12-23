//! Malformed-structure cases: declared sizes and counts, lying lengths,
//! LEB128 padding variants, memory and start edges, block depth, and the
//! round-trip evidence the crate's existing APIs support.

use crate::tests::hostile_input::builder::{
    leb128, module_of, section, CUSTOM_SECTION, FUNCTION_SECTION, FUNC_IMPORT_KIND, IMPORT_SECTION,
    MEMORY_FLAGS_MIN_ONLY, MEMORY_SECTION, START_SECTION, TYPE_INDEX_ZERO, TYPE_SECTION, U32_MAX,
};
use crate::tests::hostile_input::runner::{admission, diagnose, run};
use crate::tests::support::{
    append_custom_section, assemble, module, module_with_call_body, module_with_pages,
};
use crate::types::AdmissionPolicy;

/// The documented whole-module cap (src/types/limits.rs:62).
const MAX_MODULE_BYTES: u64 = 8 * 1024 * 1024;

/// Asserts the case returns a typed refusal (`AdmissionError`): no panic,
/// no hang, no admission. Failures carry the full diagnostic.
fn expect_refusal(name: &str, bytes: &[u8]) {
    let outcome = run(name, bytes, &admission());
    match &outcome {
        Ok(Err(_)) => {}
        Ok(Ok(report)) => panic!(
            "case {name} unexpectedly admitted: {report:?}; {}",
            diagnose(name, bytes, &outcome)
        ),
        Err(_) => panic!("{}", diagnose(name, bytes, &outcome)),
    }
}

/// Asserts the case returns (any typed outcome): no panic, no hang.
fn expect_completion(name: &str, bytes: &[u8], policy: &AdmissionPolicy) {
    let outcome = run(name, bytes, policy);
    assert!(outcome.is_ok(), "{}", diagnose(name, bytes, &outcome));
}

#[test]
fn inflated_section_sizes_are_typed_refusals() {
    let payload = leb128(13, 0);
    for (name, declared) in [
        ("size.zero", 0),
        ("size.module_limit", MAX_MODULE_BYTES),
        ("size.module_limit_plus_one", MAX_MODULE_BYTES + 1),
        ("size.u32_max", U32_MAX),
        ("size.u64_max", u64::MAX),
    ] {
        let bytes = module_of(&[section(CUSTOM_SECTION, declared, 0, &payload)]);
        expect_refusal(name, &bytes);
        expect_completion(&format!("{name}.load"), &bytes, &AdmissionPolicy::Load);
    }
}

#[test]
fn section_counts_beyond_present_bytes_are_typed_refusals() {
    for (name, id, count) in [
        ("count.types_1000", TYPE_SECTION, 1_000u64),
        ("count.imports_u32max", IMPORT_SECTION, U32_MAX),
        ("count.functions_u32max", FUNCTION_SECTION, U32_MAX),
    ] {
        // Section body: only the declared item count, zero real entries.
        let body = leb128(count, 0);
        let bytes = module_of(&[section(id, u64::try_from(body.len()).unwrap(), 0, &body)]);
        expect_refusal(name, &bytes);
    }
}

#[test]
fn import_name_lengths_that_lie_are_typed_refusals() {
    // Count 1, then an entry whose module-name length lies hugely / mildly.
    let mut huge = vec![IMPORT_SECTION];
    huge.extend_from_slice(&leb128(1, 0));
    huge.extend_from_slice(&leb128(U32_MAX, 0));
    huge.extend_from_slice(b"a");
    huge.extend_from_slice(&leb128(1, 0));
    huge.extend_from_slice(b"f");
    huge.extend_from_slice(&[FUNC_IMPORT_KIND, TYPE_INDEX_ZERO]);
    expect_refusal("import.name_len_u32_max", &huge);

    let mut mild = vec![IMPORT_SECTION];
    mild.extend_from_slice(&leb128(1, 0));
    mild.extend_from_slice(&leb128(1_000, 0));
    mild.extend_from_slice(b"abc");
    mild.extend_from_slice(&leb128(1, 0));
    mild.extend_from_slice(b"f");
    mild.extend_from_slice(&[FUNC_IMPORT_KIND, TYPE_INDEX_ZERO]);
    expect_refusal("import.name_len_1000_of_3", &mild);
}

#[test]
fn memory_pages_above_limit_are_typed_refusals() {
    // Memory section: count 1, flags min-only, min pages u32::MAX.
    let mut bytes = vec![MEMORY_SECTION];
    bytes.extend_from_slice(&leb128(1, 0));
    bytes.push(MEMORY_FLAGS_MIN_ONLY);
    bytes.extend_from_slice(&leb128(U32_MAX, 0));
    expect_refusal("memory.pages_u32_max", &module_of(&[bytes]));
    for (name, pages) in [
        ("memory.pages_1025", 1_025u32),
        ("memory.pages_65536", 65_536),
    ] {
        let seeded = module_with_pages(pages);
        expect_refusal(name, &seeded);
    }
}

#[test]
fn start_index_out_of_range_is_typed_refusal() {
    let bytes = module_of(&[section(START_SECTION, 1, 0, &leb128(99, 0))]);
    expect_refusal("start.index_99", &bytes);
}

#[test]
fn leb128_padding_variants_are_typed_refusals() {
    let payload = leb128(13, 0);
    for (name, padding) in [("leb.padding_4", 4usize), ("leb.padding_5", 5)] {
        let bytes = module_of(&[section(CUSTOM_SECTION, 0, padding, &payload)]);
        expect_refusal(name, &bytes);
    }
}

#[test]
fn block_depth_beyond_bound_is_typed_refusal() {
    for (name, depth, refusal) in [("depth.256", 256usize, false), ("depth.257", 257, true)] {
        let mut body = String::new();
        for _ in 0..depth {
            body.push_str("(block ");
        }
        for _ in 0..depth {
            body.push(')');
        }
        let bytes = module_with_call_body("", &body);
        if refusal {
            expect_refusal(name, &bytes);
        } else {
            expect_completion(name, &bytes, &admission());
        }
    }
}

#[test]
fn valid_seeds_still_admit() {
    // The bare module lacks the required exports: it is a well-formed module
    // only under the Load policy, not under Admission.
    let bare = assemble("(module)");
    let bare_outcome = run("seed.bare.load", &bare, &AdmissionPolicy::Load);
    assert!(
        matches!(bare_outcome, Ok(Ok(_))),
        "{}",
        diagnose("seed.bare.load", &bare, &bare_outcome)
    );
    let seeds: [(&str, Vec<u8>); 3] = [
        ("seed.contract", module("")),
        (
            "seed.custom",
            append_custom_section(&module(""), "other.custom", &[7, 8, 9]),
        ),
        (
            "seed.import",
            module(
                // The exact sanctioned host import name and ABI
                // (src/sanitizer.rs SANCTIONED_HOST_IMPORTS).
                r#"(import "shamir_host" "call_checked" (func (param i32 i32 i32 i32 i32 i32) (result i64)))"#,
            ),
        ),
    ];
    for (name, bytes) in seeds {
        let outcome = run(name, &bytes, &admission());
        assert!(
            matches!(outcome, Ok(Ok(_))),
            "{}",
            diagnose(name, &bytes, &outcome)
        );
    }
}

#[test]
fn assembler_determinism_and_seed_acceptance() {
    // Honest scope: assembler determinism plus seed acceptance determinism
    // only. This is NOT decode(encode(x)) == x: the crate's only encoder is
    // the wat assembler (text -> bytes) and there is no binary -> text
    // encoder, so the inverse round-trip property stays unimplemented here.
    let wat = r#"(module
  (memory (export "memory") 1)
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (i32.store8 (i32.const 2048) (i32.const 5))
    (i64.or (i64.shl (i64.const 2048) (i64.const 32)) (i64.const 1))
  )
)"#;
    let first = assemble(wat);
    let second = assemble(wat);
    assert_eq!(first, second, "assembler is not deterministic");
    let outcome_a = run("roundtrip.a", &first, &admission());
    let outcome_b = run("roundtrip.b", &second, &admission());
    assert!(
        matches!(outcome_a, Ok(Ok(_))),
        "{}",
        diagnose("roundtrip.a", &first, &outcome_a)
    );
    assert!(
        matches!(outcome_b, Ok(Ok(_))),
        "{}",
        diagnose("roundtrip.b", &second, &outcome_b)
    );
    let report_a = outcome_a.unwrap().unwrap();
    let report_b = outcome_b.unwrap().unwrap();
    assert_eq!(report_a, report_b, "admission is not deterministic");
}
