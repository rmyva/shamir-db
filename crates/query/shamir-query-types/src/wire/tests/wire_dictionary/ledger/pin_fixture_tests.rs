use std::path::PathBuf;

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::validate_snapshot_path_pin;

#[test]
fn moved_definition_reports_exact_snapshot_pin_to_update() {
    let moved = vec![PathBuf::from("src/new/location/example.rs")];
    let error = validate_snapshot_path_pin(
        "PinnedFixture",
        Some("src/old/location/example.rs"),
        Some(&moved),
    )
    .expect_err("moved definition must fail exact pin validation");
    assert!(
        error.contains("PinnedFixture") && error.contains("src/old/location/example.rs"),
        "diagnostic names type and stale pin: {error}"
    );
    assert!(
        error.contains("update the snapshot path pin"),
        "diagnostic gives mechanical repair: {error}"
    );
}

#[test]
fn absent_definition_reports_pin_and_type() {
    let error = validate_snapshot_path_pin("PinnedFixture", Some("src/a.rs"), None)
        .expect_err("missing definition must fail exact pin validation");
    assert!(error.contains("PinnedFixture") && error.contains("src/a.rs"));
}
