//! Pins the `#[non_exhaustive]` growth boundary for the guest error and
//! value types. Source-scan based: the attribute must sit directly above
//! each declaration. If a pin fails, restore the attribute (and any
//! constructor) before changing this module.

use std::path::PathBuf;

fn source(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(path).expect("crate source is readable")
}

fn assert_annotated(rel: &str, decl: &str) {
    let src = source(rel).replace("\r\n", "\n");
    let needle = format!("#[non_exhaustive]\n{decl}");
    assert!(
        src.contains(&needle),
        "{decl} in {rel} must carry #[non_exhaustive] directly above it"
    );
}

#[test]
fn growth_candidates_are_non_exhaustive() {
    assert_annotated("src/error.rs", "pub enum ErrorKind {");
    assert_annotated("src/api/value.rs", "pub enum Value {");
    assert_annotated("src/runtime/validation.rs", "pub struct ValidationError {");
    assert_annotated("src/runtime/validation.rs", "pub struct Validation {");
}

#[test]
fn validation_error_constructor_replaces_literals() {
    let record_level = crate::ValidationError::new(None, "required");
    assert_eq!(record_level.field, None);
    assert_eq!(record_level.code, "required");

    let field_bound =
        crate::ValidationError::new(Some(vec!["address".into(), "zip".into()]), "format");
    assert_eq!(
        field_bound.field,
        Some(vec!["address".to_string(), "zip".to_string()])
    );
}
