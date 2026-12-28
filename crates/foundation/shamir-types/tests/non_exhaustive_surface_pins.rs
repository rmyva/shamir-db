//! Pins the `#[non_exhaustive]` growth boundary and the constructors that
//! replace struct literals for the annotated types. If one of these pins
//! fails, a growth-candidate type lost its attribute or its constructor —
//! restore both before changing this file.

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
    assert_annotated(
        "src/core/interner/quota/limits.rs",
        "pub enum InternerQuotaKind {",
    );
    assert_annotated(
        "src/core/interner/quota/limits.rs",
        "pub enum InternerError {",
    );
    assert_annotated(
        "src/core/interner/quota/limits.rs",
        "pub struct InternerQuota {",
    );
    assert_annotated(
        "src/core/interner/quota/process_budget.rs",
        "pub struct ProcessBudgetUsage {",
    );
}

#[test]
fn stable_resource_meta_stays_constructible() {
    // ResourceMeta is intentionally NOT #[non_exhaustive] (~190 in-tree
    // literals); this pin fails if someone adds the attribute by reflex.
    let src = source("src/entries/access/resource_meta.rs");
    let i = src
        .find("pub struct ResourceMeta")
        .expect("ResourceMeta exists");
    let before = &src[i.saturating_sub(64)..i];
    assert!(
        !before.contains("non_exhaustive"),
        "ResourceMeta must stay exhaustively constructible"
    );
}

#[test]
fn constructors_replace_literals() {
    let quota = shamir_types::core::interner::InternerQuota::new(8, 1024);
    assert_eq!(quota.max_names, 8);
    assert_eq!(quota.max_bytes, 1024);

    let usage = shamir_types::core::interner::ProcessBudgetUsage::new(1, 2, 3, 4, 5, 6);
    assert_eq!(usage.names, 1);
    assert_eq!(usage.logical_bytes, 2);
    assert_eq!(usage.resident_bytes, 3);
    assert_eq!(usage.max_names, 4);
    assert_eq!(usage.max_bytes, 5);
    assert_eq!(usage.rejections, 6);
}
