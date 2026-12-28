//! A migration document must name the language of its sources; `rust` is
//! refused with the build-and-upload hint.

use std::fs;
use std::path::PathBuf;

use shamir_types::types::record_id::RecordId;

use super::super::plan::{Plan, Refusal};
use super::{plan_migration, MigrationStep};
use crate::shell::output::ShellError;

fn document(operations: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("mig_lang_{}.json", RecordId::new()));
    fs::write(
        &path,
        format!(
            r#"{{"migrations":[{{"id":"m1","ordinal":1,"name":"one","operations":[{operations}]}}]}}"#
        ),
    )
    .expect("write the document");
    path
}

fn plan(operations: &str) -> Result<Plan, Refusal> {
    let path = document(operations);
    let planned = plan_migration(
        MigrationStep::Plan,
        &RecordId::new().to_string(),
        Some(path.to_string_lossy().into_owned()),
        true,
        false,
    );
    let _ = fs::remove_file(&path);
    planned
}

/// The refusal of a document whose source does not name `shamir`.
fn refused(operations: &str) -> String {
    let Err(refusal) = plan(operations) else {
        panic!("the document must be refused: {operations}");
    };
    assert_eq!(refusal.error, ShellError::InvalidDocument);
    refusal.detail.expect("a detail")
}

#[test]
fn a_source_without_a_language_is_refused_with_the_accepted_value() {
    let detail = refused(
        r#"{"create_function":{"name":"f","source":"@entry scalar f() -> i64 { return 1; }"}}"#,
    );
    assert!(detail.contains("--lang shamir"), "detail: {detail}");
}

#[test]
fn rust_source_is_refused_with_the_build_and_upload_hint() {
    let detail =
        refused(r#"{"create_function":{"name":"f","lang":"rust","source":"pub fn f() {}"}}"#);
    assert!(
        detail.contains("wasm32-unknown-unknown"),
        "detail: {detail}"
    );

    let detail =
        refused(r#"{"create_validator":{"name":"v","lang":"rust","source":"pub fn v() {}"}}"#);
    assert!(
        detail.contains("wasm32-unknown-unknown"),
        "detail: {detail}"
    );
}

#[test]
fn a_validator_source_needs_its_language_too() {
    let detail = refused(r#"{"create_validator":{"name":"v","source":"@validator v() {}"}}"#);
    assert!(detail.contains("--lang shamir"), "detail: {detail}");
}

#[test]
fn a_wasm_module_refuses_a_foreign_language_tag() {
    let detail = refused(r#"{"check_function":{"wasm_base64":"AGFzbQ==","lang":"rust"}}"#);
    assert!(detail.contains("wasm"), "detail: {detail}");
}

/// The document of a named `shamir` source is planned.
fn planned(operations: &str) {
    if let Err(refusal) = plan(operations) {
        panic!("refused: {:?} {:?}", refusal.error, refusal.detail);
    }
}

#[test]
fn a_shamir_source_with_its_language_plans() {
    planned(
        r#"{"create_function":{"name":"f","lang":"shamir","source":"@entry scalar f() -> i64 { return 1; }"}}"#,
    );
    planned(
        r#"{"check_function":{"lang":"shamir","source":"@entry scalar f() -> i64 { return 1; }"}}"#,
    );
    planned(r#"{"create_validator":{"name":"v","lang":"shamir","source":"@validator v() {}"}}"#);
}
