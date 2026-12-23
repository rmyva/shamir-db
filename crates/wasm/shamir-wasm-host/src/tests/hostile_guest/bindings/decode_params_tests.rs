//! Hostile-input matrix for `decode_guest_params` (bindings/call.rs:24).

use crate::runtime::params::Params;
use crate::tests::hostile_guest::bindings::mutations::{
    inflated_counts, inflated_declared_lengths, nested_fixarray, prefixes, random_strings,
    replacements,
};
use crate::tests::hostile_guest::bindings::seeds::{
    assert_round_trip_control, seed_bin_bytes, seed_list_bytes, seed_params_bytes, seed_str_bytes,
};
use crate::tests::hostile_guest::bindings::watchdog::{hex_prefix, run_case};
use crate::wasm::bindings::decode_guest_params;
use shamir_types::types::value::QueryValue;

/// Typed-outcome oracle: `Ok` must cross-check against a standalone
/// `QueryValue` decode (Ok iff the value is a map); `Err` must be one of
/// the two typed refusals, never a panic or a discarded result.
fn assert_outcome(name: String, bytes: Vec<u8>) {
    let input_len = bytes.len();
    let input_hex = hex_prefix(&bytes);
    let label = name.clone();
    let diag_hex = input_hex.clone();
    let case = move || match decode_guest_params(&bytes) {
        Ok(params) => {
            let value = QueryValue::from_bytes(&bytes)
                .expect("decode_guest_params Ok but QueryValue::from_bytes Err");
            let expected = Params::from_value(value)
                .expect("decode_guest_params Ok but Params::from_value Err");
            assert_eq!(
                params.raw(),
                expected.raw(),
                "case '{label}': decode is not deterministic for input [{diag_hex}]"
            );
        }
        Err(error) => {
            let message = error.to_string();
            assert!(
                message.starts_with("params decode error")
                    || message.starts_with("params not a map"),
                "case '{label}': untyped refusal: {message}; input = [{diag_hex}]",
            );
        }
    };
    run_case(&name, input_len, &input_hex, case);
}

#[test]
fn decode_params_accepted_seed_round_trips() {
    assert_round_trip_control();
}

#[test]
fn decode_params_refuses_prefix_and_byte_mutations() {
    let seeds = [
        ("params-map", seed_params_bytes()),
        ("value-list", seed_list_bytes()),
        ("value-str", seed_str_bytes()),
        ("value-bin", seed_bin_bytes()),
    ];
    for (seed_label, seed) in seeds {
        let all = prefixes(seed_label, &seed)
            .into_iter()
            .chain(replacements(seed_label, &seed))
            .chain(inflated_counts(seed_label, &seed))
            .chain(inflated_declared_lengths(seed_label, &seed));
        for (name, bytes) in all {
            assert_outcome(name, bytes);
        }
    }
}

#[test]
fn decode_params_refuses_pseudo_random_inputs() {
    for (name, bytes) in random_strings("decode_params", 0x5EED_2862_A4B1, 64, 96) {
        assert_outcome(name, bytes);
    }
}

/// Empty input is the minimal hostile case and must refuse with a typed error.
#[test]
fn decode_params_refuses_empty_input() {
    assert_outcome("decode_params/explicit-empty".to_string(), Vec::new());
}

/// Nesting far beyond any sane decoder bound: `decode_guest_params` refuses
/// via the typed map requirement ("params not a map"). The uncapped
/// `QueryValue::from_bytes` path (the REAL guest result decoder,
/// call_exec.rs:251) has its own red-oracle test in
/// `wasm_function::tests::result_depth_tests`.
#[test]
fn decode_params_refuses_deep_nesting_without_stack_overflow() {
    let bytes = nested_fixarray(8_192);
    assert_outcome("decode_params/deep-nesting-8192".to_string(), bytes);
}
