//! The `scalar_call` import is admitted at its exact signature only, by both
//! the admission pass and the load-time sanitizer.

use crate::abi::IMPORT_SCALAR_CALL;
use crate::tests::support::{admit, limits_with, module};
use crate::{verify_wasm_module, AdmissionError, SANCTIONED_HOST_IMPORTS};

const EXACT: &str =
    r#"(import "shamir_host" "scalar_call" (func (param i32 i32 i32 i32) (result i64)))"#;

const WRONG: [&str; 4] = [
    r#"(import "shamir_host" "scalar_call" (func (param i32 i32 i32) (result i64)))"#,
    r#"(import "shamir_host" "scalar_call" (func (param i32 i32 i32 i32 i32) (result i64)))"#,
    r#"(import "shamir_host" "scalar_call" (func (param i32 i32 i64 i32) (result i64)))"#,
    r#"(import "shamir_host" "scalar_call" (func (param i32 i32 i32 i32) (result i32)))"#,
];

fn is_wrong_scalar_call(result: Result<(), AdmissionError>) -> bool {
    matches!(
        result,
        Err(AdmissionError::WrongImportType {
            name: "scalar_call",
            ..
        })
    )
}

#[test]
fn scalar_call_import_name_is_pinned_and_sanctioned() {
    assert_eq!(IMPORT_SCALAR_CALL, "scalar_call");
    assert!(SANCTIONED_HOST_IMPORTS.contains(&("shamir_host", IMPORT_SCALAR_CALL)));
}

#[test]
fn exact_scalar_call_import_admitted() {
    let bytes = module(EXACT);
    assert!(admit(&bytes, limits_with(|_| {})).is_ok());
    assert!(verify_wasm_module(&bytes).is_ok());
}

#[test]
fn wrong_scalar_call_signatures_rejected() {
    for wrong in WRONG {
        let bytes = module(wrong);
        assert!(
            is_wrong_scalar_call(admit(&bytes, limits_with(|_| {})).map(|_| ())),
            "admission accepted {wrong}"
        );
        assert!(
            is_wrong_scalar_call(verify_wasm_module(&bytes)),
            "sanitizer accepted {wrong}"
        );
    }
}
