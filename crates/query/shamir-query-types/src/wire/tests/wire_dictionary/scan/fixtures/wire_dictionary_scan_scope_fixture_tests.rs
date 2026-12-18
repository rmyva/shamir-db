use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::super::wire_dictionary_scan_authorization::registered_helper_target;
use super::super::wire_dictionary_scan_tests::{
    check_completeness, check_snapshot_sanity, Corpus, Snapshot, FIXED_ROOTS,
};
use super::super::wire_dictionary_scan_typegraph::snapshot_pinned_path;
use super::wire_dictionary_scan_fixture_tests::{
    fixture_roots, fixture_scan_errors, fixture_snap_type, scan_of, scan_sources_with_errors,
    subscription_root_snap_types, SUBSCRIPTION_ROOT_STUBS_SRC,
};

/// A required target is a real snapshot entry, but is reachable only by the
/// requires edge. Removing that entry while retaining the edge must be caught
/// by traversal (this intentionally bypasses snapshot-loader validation).
#[test]
fn fixture_deleting_required_target_fails_traversal_but_present_target_is_reached() {
    let (scan, aliases, defining) = scan_of(&format!(
        "pub struct DbRequest {{}} pub struct DbResponse {{}} pub struct B1 {{}} {STUBS}",
        STUBS = SUBSCRIPTION_ROOT_STUBS_SRC
    ));
    let mut request = fixture_snap_type("struct", vec![]);
    request.requires.push("B1".to_string());
    let mut snapshot = Snapshot {
        schema_version: 1,
        roots: fixture_roots(),
        types: BTreeMap::from([
            ("DbRequest".to_string(), request),
            (
                "DbResponse".to_string(),
                fixture_snap_type("struct", vec![]),
            ),
            ("B1".to_string(), fixture_snap_type("struct", vec![])),
        ]),
    };
    for (name, snap) in subscription_root_snap_types() {
        snapshot.types.insert(name, snap);
    }
    let mut c = Corpus {
        scan,
        aliases,
        defining,
        snapshot,
    };
    check_snapshot_sanity(&c)
        .unwrap_or_else(|e| panic!("valid requires snapshot must pass sanity: {e}"));
    let reached = super::super::wire_dictionary_scan_typegraph::reachable_syn(&c, FIXED_ROOTS)
        .expect("the present required target resolves");
    assert!(
        reached.contains("B1"),
        "DbRequest.requires must reach B1: {reached:?}"
    );
    check_completeness(&c).unwrap_or_else(|e| panic!("present required target passes: {e}"));

    c.snapshot.types.remove("B1").expect("B1 was present");
    let err =
        check_completeness(&c).expect_err("deleting a required snapshot entry must fail traversal");
    assert!(
        err.contains("DbRequest") && err.contains("B1") && err.contains("requires"),
        "requires-edge traversal failure must name owner DbRequest and deleted target B1: {err}"
    );
}

#[test]
fn fixture_cfg_on_inline_module_and_alias_fails_scan_with_context() {
    for (shape, item) in [
        (
            "inline module hidden",
            "#[cfg(feature = \"magic\")] mod hidden { pub struct Hidden {} }",
        ),
        (
            "type alias Hidden",
            "#[cfg(feature = \"magic\")] pub type Hidden = u32;",
        ),
        (
            "type alias Hidden",
            "#[cfg_attr(test, allow(dead_code))] pub type Hidden = u32;",
        ),
    ] {
        let errs = fixture_scan_errors(&format!("mod outer {{ {item} }}"));
        assert!(
            errs.iter().any(|error| {
                error.contains("fixture.rs") && error.contains("cfg") && error.contains(shape)
            }),
            "failure must name source path and {shape}, got: {errs:?}"
        );
    }
}

#[test]
fn fixture_cfg_attr_serde_default_is_rejected_as_cfg_attr() {
    let errs = fixture_scan_errors(
        "mod m { pub struct DbRequest { #[cfg_attr(test, serde(default))] a: u32 } }",
    );
    assert!(
        errs.iter().any(|error| {
            error.contains("fixture.rs")
                && error.contains("cfg_attr")
                && error.contains("DbRequest.a")
        }),
        "cfg_attr(test, serde(default)) must fail with path and field shape: {errs:?}"
    );
}

/// Direct `IdPath` decoding needs no named helper registration; a stale
/// `de_field_path` target is rejected even at its former module scope.
#[test]
fn fixture_path_decode_is_direct_id_path_without_named_fallback_helper() {
    let file = Path::new("src/read/filter/filter_enum.rs");
    let source = "pub struct DbRequest { a: crate::read::IdPath }";
    let ((scan, _, _), errs) = scan_sources_with_errors(&[(file.to_path_buf(), source)]);
    assert!(errs.is_empty(), "direct IdPath field passes: {errs:?}");
    assert_eq!(scan["DbRequest"].fields[0].ty, "crate::read::IdPath");
    assert!(
        !registered_helper_target(file, "read::filter::filter_enum", "de_field_path",)
            .expect("helper registration lookup succeeds")
    );
}

#[test]
fn fixture_qualified_paths_to_inline_type_fail_closed_with_scope_context() {
    let root_path = PathBuf::from("src/root.rs");
    let alpha_path = PathBuf::from("src/alpha.rs");
    // Root is deliberately first: checking only each file as it is scanned
    // misses this reference before alpha.rs contributes the inline definition.
    let root_src = "pub struct DbRequest { target: crate::alpha::Target } pub struct DbResponse {}";
    let alpha_src =
        "mod hidden { pub struct Target { child: InlineChild } pub struct InlineChild {} }";
    let ((scan, aliases, defining), scan_errs) = scan_sources_with_errors(&[
        (
            root_path,
            &format!("{root_src} {STUBS}", STUBS = SUBSCRIPTION_ROOT_STUBS_SRC),
        ),
        (alpha_path.clone(), alpha_src),
    ]);
    let mut types = ["DbRequest", "DbResponse", "Target", "InlineChild"]
        .into_iter()
        .map(|name| (name.to_string(), fixture_snap_type("struct", vec![])))
        .collect::<BTreeMap<_, _>>();
    types.insert("Target".to_string(), fixture_snap_type("struct", vec![]));
    types.get_mut("Target").unwrap().path = Some("src/alpha.rs".to_string());
    for (name, snap) in subscription_root_snap_types() {
        types.insert(name, snap);
    }
    assert_eq!(
        snapshot_pinned_path(&types["Target"], &defining["Target"]),
        Some(&alpha_path),
        "fixture pins Target to alpha.rs"
    );
    assert!(scan.contains_key("Target") && scan.contains_key("InlineChild"));
    assert!(
        scan_errs.iter().any(|error| {
            error.contains("src/root.rs")
                && error.contains("src/alpha.rs")
                && error.contains("inline module alpha::hidden")
                && error.contains("Target")
                && error.contains("crate::alpha::Target")
        }),
        "short qualified reference must fail with defining file and inline module: {scan_errs:?}"
    );

    let corpus = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types,
        },
    };
    check_snapshot_sanity(&corpus)
        .unwrap_or_else(|e| panic!("inline fixture snapshot passes sanity: {e}"));

    // This implementation deliberately refuses even the exact inline-module
    // qualifier rather than claiming to model inline source identity.
    let exact_root_src =
        "pub struct DbRequest { target: crate::alpha::hidden::Target } pub struct DbResponse {}";
    let ((_, _, exact_defining), exact_errs) = scan_sources_with_errors(&[
        (PathBuf::from("src/root.rs"), exact_root_src),
        (alpha_path, alpha_src),
    ]);
    assert!(
        exact_errs.iter().any(|error| {
            error.contains("src/root.rs")
                && error.contains("src/alpha.rs")
                && error.contains("inline module alpha::hidden")
                && error.contains("crate::alpha::hidden::Target")
        }) && exact_defining.contains_key("Target"),
        "exact qualification is explicitly refused until inline identity is modeled: {exact_errs:?}"
    );

    let no_reference = "pub struct DbRequest {} pub struct DbResponse {}";
    let (_, no_reference_errs) = scan_sources_with_errors(&[
        (PathBuf::from("src/root.rs"), no_reference),
        (PathBuf::from("src/alpha.rs"), alpha_src),
    ]);
    assert!(
        no_reference_errs.is_empty(),
        "an unrelated inline Target without a qualified reference is allowed: {no_reference_errs:?}"
    );
}
