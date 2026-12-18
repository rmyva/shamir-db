//! Dictionary-import ABI gate (design `field-id-wasm-guest.md` §2): the
//! three new host imports are admitted at their exact signatures,
//! anything else is still refused, and the names are pinned.

use crate::abi::{IMPORT_DB_DICTIONARY, IMPORT_DB_REFRESH, IMPORT_DB_TOUCH_FIELDS};
use crate::tests::support::{admit, limits_with, module};
use crate::AdmissionError;

const DICT_OK: &str =
    r#"(import "shamir_host" "db_dictionary" (func (param i32 i32) (result i64)))"#;
const DICT_BAD: &str =
    r#"(import "shamir_host" "db_dictionary" (func (param i32 i32 i32) (result i64)))"#;
const TOUCH_OK: &str =
    r#"(import "shamir_host" "db_touch_fields" (func (param i32 i32 i32 i32) (result i64)))"#;
const TOUCH_BAD: &str =
    r#"(import "shamir_host" "db_touch_fields" (func (param i64 i32 i32 i32) (result i64)))"#;
const REFRESH_OK: &str =
    r#"(import "shamir_host" "db_refresh" (func (param i64 i32 i32) (result i64)))"#;
const REFRESH_BAD: &str =
    r#"(import "shamir_host" "db_refresh" (func (param i32 i32 i32) (result i64)))"#;

#[test]
fn db_dictionary_import_admitted() {
    let bytes = module(DICT_OK);
    assert!(admit(&bytes, limits_with(|_| {})).is_ok());
}

#[test]
fn db_touch_fields_import_admitted() {
    let bytes = module(TOUCH_OK);
    assert!(admit(&bytes, limits_with(|_| {})).is_ok());
}

#[test]
fn db_refresh_import_admitted() {
    let bytes = module(REFRESH_OK);
    assert!(admit(&bytes, limits_with(|_| {})).is_ok());
}

#[test]
fn db_dictionary_wrong_signature_rejected() {
    let bytes = module(DICT_BAD);
    assert!(matches!(
        admit(&bytes, limits_with(|_| {})),
        Err(AdmissionError::WrongImportType {
            name: "db_dictionary",
            ..
        })
    ));
}

#[test]
fn db_touch_fields_wrong_signature_rejected() {
    let bytes = module(TOUCH_BAD);
    assert!(matches!(
        admit(&bytes, limits_with(|_| {})),
        Err(AdmissionError::WrongImportType {
            name: "db_touch_fields",
            ..
        })
    ));
}

#[test]
fn db_refresh_wrong_signature_rejected() {
    let bytes = module(REFRESH_BAD);
    assert!(matches!(
        admit(&bytes, limits_with(|_| {})),
        Err(AdmissionError::WrongImportType {
            name: "db_refresh",
            ..
        })
    ));
}

#[test]
fn unknown_dictionary_like_import_refused() {
    let bytes =
        module(r#"(import "shamir_host" "db_dictionary2" (func (param i32 i32) (result i64)))"#);
    assert!(matches!(
        admit(&bytes, limits_with(|_| {})),
        Err(AdmissionError::UnsanctionedImport { name, .. }) if name == "db_dictionary2"
    ));
}

#[test]
fn dictionary_import_names_are_unique_and_pinned() {
    let names = [
        IMPORT_DB_DICTIONARY,
        IMPORT_DB_TOUCH_FIELDS,
        IMPORT_DB_REFRESH,
    ];
    assert_eq!(names[0], "db_dictionary");
    assert_eq!(names[1], "db_touch_fields");
    assert_eq!(names[2], "db_refresh");
    for (i, a) in names.iter().enumerate() {
        for b in &names[i + 1..] {
            assert_ne!(a, b);
        }
    }
}
