//! Real-graph fixture and traversal unit tests for the wire-dictionary
//! pinning test (WIRE-DICT-1). Split out of
//! `wire_dictionary_scan_tests.rs` (file size cap): these tests prove the
//! truncation/append rule (CHECK 1) and the completeness machinery (CHECK
//! 2) non-vacuous against an ACTUAL scan of a minimal source fixture
//! through the REAL `collect_items` + REAL checks, plus unit tests for
//! `type_graph_edges` and the hand-built-graph traversal.
//!
//! TRUNCATION SEMANTICS (design, pinned here): a source SHORTER than the
//! snapshot is a REMOVAL and fails ("protocol version change required");
//! the ONLY tolerated length difference is a source with MORE trailing
//! members (pure APPEND, asserted to PASS); a member missing from the
//! MIDDLE fails; a REORDER fails.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::wire_dictionary_scan_authorization::check_inline_qualified_type_references;
use super::super::wire_dictionary_scan_source::{collect_items, ScanEntry};
use super::super::wire_dictionary_scan_tests::verify_decode_helpers;
use super::super::wire_dictionary_scan_tests::{
    check_all_types, check_completeness, check_one_type, check_snapshot_sanity, reachable, Corpus,
    SnapAttr, SnapField, SnapHelper, SnapVariant, Snapshot, SnapshotType, FIXED_ROOTS, PRIMITIVES,
};
use super::super::wire_dictionary_scan_typegraph::{snapshot_pinned_path, syn_type_edges};

#[test]
fn fixture_missing_decode_helper_name_fails_real_verifier() {
    let mut owner = fixture_snap_type("struct", vec![]);
    owner.decode_helpers.push(SnapHelper {
        name: "MissingFixtureHelper".to_string(),
        file: "src/wire/tests/wire_dictionary/scan/fixtures/wire_dictionary_scan_fixture_tests.rs"
            .to_string(),
    });
    let snapshot = Snapshot {
        schema_version: 1,
        roots: fixture_roots(),
        types: BTreeMap::from([("FixtureOwner".to_string(), owner)]),
    };
    let err = verify_decode_helpers(&snapshot)
        .expect_err("a decode helper missing from its named file must fail verification");
    assert!(
        err.contains("FixtureOwner")
            && err.contains("MissingFixtureHelper")
            && err.contains("wire_dictionary_scan_fixture_tests.rs"),
        "failure must name owner, helper, and fixture path, got: {err}"
    );
}
type FixtureScan = (
    BTreeMap<String, ScanEntry>,
    BTreeMap<String, String>,
    BTreeMap<String, Vec<std::path::PathBuf>>,
);

/// Three independent leaves are exercised below: `A.b: Vec<B1>`,
/// `A.pair: (B2, u32)`, and `DbResponse.c: C`.
const FIXTURE_SRC: &str = "mod m { \
    pub struct DbRequest { a: A } \
    pub struct DbResponse { c: C } \
    pub struct A { b: Vec<B1>, pair: (B2, u32) } \
    pub struct B1 { x: u32 } \
    pub struct B2 { x: u32 } \
    pub struct C { y: u32 } \
    pub struct SubscriptionPush {} \
    pub enum SubscriptionData {} \
    pub enum SubscriptionResultValue {} \
    pub struct ReplicatedEvent {} \
}";

/// The same graph with only A's Vec<B1> field removed.
const FIXTURE_SRC_MIDDLE_REMOVED: &str = "mod m { \
    pub struct DbRequest { a: A } \
    pub struct DbResponse { c: C } \
    pub struct A { pair: (B2, u32) } \
    pub struct B1 { x: u32 } \
    pub struct B2 { x: u32 } \
    pub struct C { y: u32 } \
}";

/// The fixture graph WITHOUT DbRequest — used to prove the root-definition
/// sanity rule (a seeded root name with no scanned definition fails).
const FIXTURE_SRC_NO_ROOT: &str = "mod m { \
    pub struct DbResponse { c: C } \
    pub struct A { b: B1 } \
    pub struct B1 { x: u32 } \
    pub struct B2 { x: u32 } \
    pub struct C { y: u32 } \
    pub struct SubscriptionPush {} \
    pub enum SubscriptionData {} \
    pub enum SubscriptionResultValue {} \
    pub struct ReplicatedEvent {} \
}";

pub(super) fn scan_of(src: &str) -> FixtureScan {
    scan_sources(&[(PathBuf::from("fixture.rs"), src)])
}

fn scan_sources(sources: &[(PathBuf, &str)]) -> FixtureScan {
    let (scan, errs) = scan_sources_with_errors(sources);
    assert!(errs.is_empty(), "fixture scan errors: {errs:?}");
    scan
}

pub(super) fn scan_sources_with_errors(sources: &[(PathBuf, &str)]) -> (FixtureScan, Vec<String>) {
    let mut scan = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut defining: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    let mut errs = Vec::new();
    for (path, src) in sources {
        let file = syn::parse_file(src).expect("fixture parses");
        collect_items(
            &file.items,
            &mut scan,
            &mut aliases,
            &mut defining,
            path,
            &mut errs,
        );
    }
    check_inline_qualified_type_references(&defining, &mut errs);
    ((scan, aliases, defining), errs)
}

fn fixture_scan() -> FixtureScan {
    scan_of(FIXTURE_SRC)
}

pub(super) fn fixture_snap_type(kind: &str, fields: Vec<SnapField>) -> SnapshotType {
    SnapshotType {
        crate_name: "shamir-query-types".to_string(),
        path: Some("src/fixture.rs".to_string()),
        kind: kind.to_string(),
        impl_kind: "derived".to_string(),
        verdict: "named".to_string(),
        reason: String::new(),
        unreachable_reason: String::new(),
        decode_helpers: Vec::new(),
        requires: Vec::new(),
        serde: Vec::new(),
        fields,
        variants: Vec::new(),
    }
}

fn fixture_snap_field(name: &str, ty: &str) -> SnapField {
    SnapField {
        name: name.to_string(),
        wire: name.to_string(),
        ty: ty.to_string(),
        serde: Vec::new(),
    }
}

pub(super) fn fixture_snap_variant(name: &str, shape: &str, fields: Vec<SnapField>) -> SnapVariant {
    SnapVariant {
        name: name.to_string(),
        shape: shape.to_string(),
        wire: name.to_string(),
        serde: Vec::new(),
        fields,
    }
}

pub(super) fn fixture_roots() -> Vec<String> {
    FIXED_ROOTS.iter().map(|r| r.to_string()).collect()
}

/// The fixture DECLARATIONS of the three production subscription roots.
/// Every fixture corpus that must PASS `check_snapshot_sanity` has to scan
/// a definition for each fixed root, and the fixture sources do not read
/// the production files that define the subscription roots — so the
/// sanity-passing fixture graphs carry these three seed stubs.
pub(super) const SUBSCRIPTION_ROOT_STUBS_SRC: &str = "pub struct SubscriptionPush {} pub enum SubscriptionData {} pub enum SubscriptionResultValue {} pub struct ReplicatedEvent {}";

/// The matching snapshot entries for [`SUBSCRIPTION_ROOT_STUBS_SRC`]: the
/// stub roots are reached by the completeness closure, so each needs its
/// own (kind-correct) snapshot entry.
pub(super) fn subscription_root_snap_types() -> Vec<(String, SnapshotType)> {
    [
        ("SubscriptionPush", "struct"),
        ("SubscriptionData", "enum"),
        ("SubscriptionResultValue", "enum"),
        ("ReplicatedEvent", "struct"),
    ]
    .into_iter()
    .map(|(name, kind)| (name.to_string(), fixture_snap_type(kind, vec![])))
    .collect()
}

/// CHECK 1 fixture harness: real scan of the given source, a snapshot for A
/// that pins the given field list, then the REAL `check_one_type`
/// collector. Returns all collected mismatch strings (empty = passes).
fn check_fixture_a_src(src: &str, snap_fields: Vec<SnapField>) -> Vec<String> {
    let (scan, _aliases, _defining) = scan_of(src);
    let rec = scan.get("A").expect("fixture defines A");
    let snap = fixture_snap_type("struct", snap_fields);
    let mut mism = Vec::new();
    check_one_type("A", &snap, rec, &mut mism);
    mism
}

fn check_fixture_a(snap_fields: Vec<SnapField>) -> Vec<String> {
    check_fixture_a_src(FIXTURE_SRC, snap_fields)
}

/// A fixture Corpus with the given leaf REMOVED from the snapshot (all
/// other fixture types present) — the input for the per-edge fail cases.
fn fixture_corpus_without_leaf(leaf: &str) -> Corpus {
    let mut c = complete_fixture_corpus();
    assert!(
        c.snapshot.types.remove(leaf).is_some(),
        "fixture snapshot contained target leaf {leaf}"
    );
    c
}

/// EDGE ISOLATION (i): B1 is reachable only through A's `Vec<B1>` edge.
/// Removing it from the snapshot fails completeness naming B1 and does not
/// implicate B2 or C.
#[test]
fn fixture_missing_generic_leaf_b1_fails_completeness_isolated() {
    let c = fixture_corpus_without_leaf("B1");
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("sanity should pass: {e}"));
    let err = check_completeness(&c).expect_err("missing reachable B1 must fail completeness");
    assert!(
        err.contains("wire type B1") && err.contains("missing"),
        "failure must name the missing generic target B1, got: {err}"
    );
    assert!(
        !err.contains("wire type B2") && !err.contains("wire type C"),
        "the tuple and response edges are intact, got: {err}"
    );
}

/// EDGE ISOLATION (ii): B2 is reachable only through A's `(B2, u32)` tuple
/// edge. Removing it from the snapshot fails completeness naming B2 and does
/// not implicate B1 or C.
#[test]
fn fixture_missing_tuple_leaf_b2_fails_completeness_isolated() {
    let c = fixture_corpus_without_leaf("B2");
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("sanity should pass: {e}"));
    let err = check_completeness(&c).expect_err("missing reachable B2 must fail completeness");
    assert!(
        err.contains("wire type B2") && err.contains("missing"),
        "failure must name the missing tuple target B2, got: {err}"
    );
    assert!(
        !err.contains("wire type B1") && !err.contains("wire type C"),
        "the generic and response edges are intact, got: {err}"
    );
}

/// EDGE ISOLATION (iii): the C leaf removed (reachable ONLY through
/// DbResponse's `c: C` edge) must FAIL completeness naming C and ONLY C —
/// both independent A leaves remain present.
#[test]
fn fixture_missing_leaf_c_fails_completeness_isolated() {
    let c = fixture_corpus_without_leaf("C");
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("sanity should pass: {e}"));
    let err = check_completeness(&c).expect_err("missing reachable C must fail completeness");
    assert!(
        err.contains("wire type C"),
        "failure must name the missing type C, got: {err}"
    );
    assert!(
        !err.contains("wire type B1") && !err.contains("wire type B2"),
        "A's two independent edges are intact — the failure must not implicate B1/B2, got: {err}"
    );
}

fn complete_fixture_corpus() -> Corpus {
    let (scan, aliases, defining) = fixture_scan();
    let mut types = BTreeMap::new();
    for name in ["DbRequest", "DbResponse", "A", "B1", "B2", "C"] {
        types.insert(name.to_string(), fixture_snap_type("struct", vec![]));
    }
    for (name, snap) in subscription_root_snap_types() {
        types.insert(name, snap);
    }
    types.insert(
        "DbRequest".to_string(),
        fixture_snap_type("struct", vec![fixture_snap_field("a", "A")]),
    );
    types.insert(
        "A".to_string(),
        fixture_snap_type(
            "struct",
            vec![
                fixture_snap_field("b", "Vec<B1>"),
                fixture_snap_field("pair", "(B2, u32)"),
            ],
        ),
    );
    types.insert(
        "DbResponse".to_string(),
        fixture_snap_type("struct", vec![fixture_snap_field("c", "C")]),
    );
    Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types,
        },
    }
}

/// A visited snapshot entry cannot retain an unreachable justification:
/// CHECK 2 rejects the stale metadata and names the entry.
#[test]
fn fixture_stale_unreachable_reason_on_visited_entry_fails_completeness() {
    let mut c = complete_fixture_corpus();
    c.snapshot
        .types
        .get_mut("B1")
        .expect("snapshot includes B1")
        .unreachable_reason = "stale fixture reason".to_string();
    let err = check_completeness(&c)
        .expect_err("a visited entry carrying stale unreachable_reason must fail");
    assert!(
        err.contains("B1"),
        "stale-reason failure must name the visited snapshot entry, got: {err}"
    );
}

/// Bypass snapshot-loader sanity: inject a never-existing target into an
/// in-memory corpus and require the real traversal/checker to name its owner
/// and missing target.
#[test]
fn fixture_missing_required_target_fails_completeness_with_owner_and_name() {
    let mut c = complete_fixture_corpus();
    c.snapshot
        .types
        .get_mut("DbRequest")
        .expect("snapshot includes root owner")
        .requires
        .push("NotThere".to_string());
    let err = check_completeness(&c).expect_err("a missing required target must fail completeness");
    assert!(
        err.contains("snapshot type DbRequest requires") && err.contains("NotThere"),
        "requires-edge failure must name owner and missing target, got: {err}"
    );
}

/// CHECK 1 collector: one removed source field plus a renamed snapshot prefix
/// must report both length and positional mismatches instead of returning at
/// the length guard. The enum case pins the same rule for variant lists.
#[test]
fn fixture_removed_field_and_renamed_prefix_collect_both_mismatches() {
    let (scan, _aliases, _defining) = fixture_scan();
    let mut mismatches = Vec::new();
    let a_snapshot = fixture_snap_type(
        "struct",
        vec![
            fixture_snap_field("renamed_b", "Vec<B1>"),
            fixture_snap_field("pair", "(B2, u32)"),
            fixture_snap_field("removed", "u64"),
        ],
    );
    check_one_type(
        "A",
        &a_snapshot,
        scan.get("A").expect("fixture defines A"),
        &mut mismatches,
    );
    assert!(
        mismatches.iter().any(|m| m.contains("field list length"))
            && mismatches
                .iter()
                .any(|m| { m.contains("field #0") && m.contains("field named `renamed_b`") }),
        "field collector must report length and renamed-prefix mismatches together: {mismatches:?}"
    );

    let enum_scan = scan_of("mod m { pub enum FixtureEnum { First, Second } }");
    let mut enum_snapshot = fixture_snap_type("enum", vec![]);
    enum_snapshot.variants = vec![
        fixture_snap_variant("RenamedFirst", "unit", vec![]),
        fixture_snap_variant("Second", "unit", vec![]),
        fixture_snap_variant("Removed", "unit", vec![]),
    ];
    check_one_type(
        "FixtureEnum",
        &enum_snapshot,
        enum_scan
            .0
            .get("FixtureEnum")
            .expect("fixture enum is scanned"),
        &mut mismatches,
    );
    assert!(
        mismatches.iter().any(|m| m.contains("variant list length"))
            && mismatches.iter().any(|m| {
                m.contains("variant #0") && m.contains("variant named `RenamedFirst`")
            }),
        "variant collector must report length and renamed-prefix mismatches together: {mismatches:?}"
    );
}

/// EDGE ISOLATION (pass case): with all three independent leaves present the
/// REAL checks pass — each fail case above removes exactly one target.
#[test]
fn fixture_complete_graph_with_independent_leaves_passes_real_checks() {
    let c = complete_fixture_corpus();
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("{e}"));
    check_completeness(&c).unwrap_or_else(|e| panic!("{e}"));
}

/// ROOT SANITY (i): an empty-roots snapshot must FAIL sanity (completeness
/// would still run from the FIXED roots — it is never driven by the
/// snapshot's list).
#[test]
fn fixture_empty_roots_fail_sanity() {
    let (scan, aliases, defining) = fixture_scan();
    let types: BTreeMap<String, SnapshotType> = BTreeMap::new();
    let c = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: Vec::new(),
            types,
        },
    };
    let err = check_snapshot_sanity(&c).expect_err("empty roots must fail sanity");
    assert!(err.contains("roots"), "failure must name roots, got: {err}");
}

/// ROOT SANITY (ii): a seeded root name WITHOUT a scanned definition fails
/// sanity — a root the traversal cannot start from.
#[test]
fn fixture_root_without_definition_fails_sanity() {
    // The scan defines DbResponse but NOT DbRequest; roots must still be
    // exactly the fixed set to reach this rule, so the set passes and the
    // missing definition is what fires.
    let (scan, aliases, defining) = scan_of(FIXTURE_SRC_NO_ROOT);
    let types = [
        ("DbResponse", "struct"),
        ("A", "struct"),
        ("B1", "struct"),
        ("B2", "struct"),
        ("C", "struct"),
        ("SubscriptionPush", "struct"),
        ("SubscriptionData", "enum"),
        ("SubscriptionResultValue", "enum"),
        ("ReplicatedEvent", "struct"),
    ]
    .into_iter()
    .map(|(name, kind)| (name.to_string(), fixture_snap_type(kind, vec![])))
    .collect();
    let c = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types,
        },
    };
    let err = check_snapshot_sanity(&c).expect_err("undefined root must fail sanity");
    assert!(
        err.contains("DbRequest") && err.contains("no definition"),
        "failure must name the undefined root, got: {err}"
    );
}

// ---------------------------------------------------------------------------
// CHECK 1 implementation-kind fixtures: run through the aggregate driver
// with a pinned source file and a hand-built Corpus.
// ---------------------------------------------------------------------------

pub(super) fn check_fixture_enum_impl_kind(
    type_name: &str,
    source: &str,
    snapshot_impl: &str,
    snapshot_serde: Vec<SnapAttr>,
    snapshot_variants: Vec<SnapVariant>,
) -> Vec<String> {
    let source_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "src/wire/tests/wire_dictionary/scan/fixtures/implementation_classification_sources.txt",
    );
    let ((scan, aliases, defining), errs) = scan_sources_with_errors(&[(source_path, source)]);
    assert!(errs.is_empty(), "fixture scan errors: {errs:?}");
    let mut snap = fixture_snap_type("enum", vec![]);
    snap.path = Some(
        "src/wire/tests/wire_dictionary/scan/fixtures/implementation_classification_sources.txt"
            .to_string(),
    );
    snap.impl_kind = snapshot_impl.to_string();
    snap.serde = snapshot_serde;
    snap.variants = snapshot_variants;
    let corpus = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types: BTreeMap::from([(type_name.to_string(), snap)]),
        },
    };
    check_all_types(&corpus)
}

fn swapped_fixture_enum_variants() -> Vec<SnapVariant> {
    vec![
        fixture_snap_variant("Second", "unit", vec![]),
        fixture_snap_variant("First", "unit", vec![]),
    ]
}

#[test]
fn fixture_unreachable_source_enum_order_mismatch_is_reported_by_aggregate_check() {
    // Before CHECK 2 was extended, check_all_types unconditionally skipped
    // every entry carrying unreachable_reason, so this swapped order passed.
    let source_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "src/wire/tests/wire_dictionary/scan/fixtures/implementation_classification_sources.txt",
    );
    let source = "#[derive(serde::Serialize, serde::Deserialize)] \
        pub enum FixtureUnreachableDerived { First, Second }";
    let ((scan, aliases, defining), errs) = scan_sources_with_errors(&[(source_path, source)]);
    assert!(errs.is_empty(), "fixture scan errors: {errs:?}");
    let mut snap = fixture_snap_type("enum", vec![]);
    snap.path = Some(
        "src/wire/tests/wire_dictionary/scan/fixtures/implementation_classification_sources.txt"
            .to_string(),
    );
    snap.unreachable_reason = "not reachable from the wire roots (fixture)".to_string();
    snap.variants = swapped_fixture_enum_variants();
    let corpus = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types: BTreeMap::from([("FixtureUnreachableDerived".to_string(), snap)]),
        },
    };

    let mismatches = check_all_types(&corpus);
    assert!(
        mismatches.iter().any(|m| m.contains("variant #0")),
        "aggregate check must catch swapped source variants despite unreachable_reason: {mismatches:?}"
    );
}

#[test]
fn fixture_plain_derived_enum_order_mismatch_is_reported() {
    let mismatches = check_fixture_enum_impl_kind(
        "FixturePlainDerived",
        "#[derive(serde::Serialize, serde::Deserialize)] \
        pub enum FixturePlainDerived { First, Second }",
        "hand_written",
        vec![],
        swapped_fixture_enum_variants(),
    );
    assert!(
        mismatches.iter().any(|m| m.contains("variant #0"))
            && mismatches.iter().any(|m| {
                m.contains("snapshot impl=hand_written") && m.contains("source impl=plain-derived")
            }),
        "plain-derived order and both implementation kinds must be reported: {mismatches:?}"
    );
}

#[test]
fn fixture_wire_codec_derived_enum_order_is_pinned_from_source() {
    let mismatches = check_fixture_enum_impl_kind(
        "FixtureWireCodecDerived",
        "#[derive(WireCodec)] pub enum FixtureWireCodecDerived { First, Second }",
        "hand_written",
        vec![SnapAttr {
            name: "remote".to_string(),
            value: Some("Self".to_string()),
        }],
        swapped_fixture_enum_variants(),
    );
    assert!(
        mismatches.iter().any(|m| m.contains("variant #0")),
        "WireCodec-derived order mismatch must fail: {mismatches:?}"
    );
    assert!(
        mismatches
            .iter()
            .all(|m| !m.contains("implementation classification mismatch")),
        "impl=derived is correct for a WireCodec enum: {mismatches:?}"
    );
}

#[test]
fn fixture_hand_written_serde_pair_swapped_order_passes() {
    let mismatches = check_fixture_enum_impl_kind(
        "FixtureHandWritten",
        "pub enum FixtureHandWritten { First, Second } \
        impl serde::Serialize for FixtureHandWritten {} \
        impl<'de> serde::Deserialize<'de> for FixtureHandWritten {}",
        "hand_written",
        vec![],
        swapped_fixture_enum_variants(),
    );
    assert!(
        mismatches.is_empty(),
        "hand-written Serialize + Deserialize does not receive a positional check: {mismatches:?}"
    );
}

/// APPEND: the source (b, pair) may carry MORE trailing members than the
/// snapshot pins — the ONLY tolerated length difference, BY DESIGN.
#[test]
fn fixture_appended_trailing_field_passes() {
    // Snapshot pins only the first source field; `pair` is a trailing
    // source APPEND (a snapshot shorter than the source at the TAIL).
    let mism = check_fixture_a(vec![fixture_snap_field("b", "Vec<B1>")]);
    assert!(
        mism.is_empty(),
        "a trailing source APPEND must be tolerated, got: {mism:?}"
    );
}

/// REMOVAL: the source is SHORTER than the snapshot — the snapshot expects
/// a member the source no longer declares at that position. That is a
/// REMOVAL and must fail ("protocol version change required"); a snapshot
/// shorter than the source at the tail is the APPEND case above and is
/// tolerated BY DESIGN.
#[test]
fn fixture_source_shortened_fails() {
    // Snapshot pins (b, pair, extra): longer than the source's (b, pair) —
    // i.e. the source is shorter than the snapshot by one member, which is
    // a removal, never a tolerated tail difference.
    let fields = vec![
        fixture_snap_field("b", "Vec<B1>"),
        fixture_snap_field("pair", "(B2, u32)"),
        fixture_snap_field("extra", "u64"), // source has no #2
    ];
    let mism = check_fixture_a(fields);
    assert!(
        !mism.is_empty(),
        "a source shorter than the snapshot (removal) must fail"
    );
    assert!(
        mism.iter()
            .any(|m| m.contains("protocol version change required")),
        "removal failure must demand a protocol version change, got: {mism:?}"
    );
    assert!(
        mism.iter().any(|m| m.contains("field list length")),
        "failure must be the field-list-length guard, got: {mism:?}"
    );
}

/// MIDDLE REMOVAL: the source no longer declares `b` at position 0, so it
/// is SHORTER than the snapshot (`Vec<B1>`, `(B2, u32)`) — the removal guard must fire AND
/// no positional compare may silently re-align `pair` to snapshot #0.
#[test]
fn fixture_middle_removal_fails() {
    let mism = check_fixture_a_src(
        FIXTURE_SRC_MIDDLE_REMOVED,
        vec![
            fixture_snap_field("b", "Vec<B1>"),
            fixture_snap_field("pair", "(B2, u32)"),
        ],
    );
    assert!(
        !mism.is_empty(),
        "a middle removal (source shortened) must fail"
    );
    assert!(
        mism.iter()
            .any(|m| m.contains("protocol version change required")),
        "removal failure must demand a protocol version change, got: {mism:?}"
    );
}

/// REORDER: same members, different order — the positional compare fails
/// on position 0 and reports ALL positional mismatches (collector, not
/// early-return).
#[test]
fn fixture_reorder_fails() {
    let mism = check_fixture_a(vec![
        fixture_snap_field("pair", "(B2, u32)"),
        fixture_snap_field("b", "Vec<B1>"),
    ]);
    assert!(
        mism.len() >= 2,
        "reorder must report at least the two swapped positions (all mismatches), got: {mism:?}"
    );
    assert!(
        mism.iter().any(|m| m.contains("field #0")) && mism.iter().any(|m| m.contains("field #1")),
        "reorder failure must name BOTH swapped positions, got: {mism:?}"
    );
}

/// Scan fixture source through the real collector and return every error.
pub(super) fn fixture_scan_errors(src: &str) -> Vec<String> {
    fixture_scan_errors_at(Path::new("fixture.rs"), src)
}

pub(super) fn fixture_scan_errors_at(path: &Path, src: &str) -> Vec<String> {
    let file = syn::parse_file(src).expect("fixture parses");
    let mut scan = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut defining = BTreeMap::new();
    let mut errs = Vec::new();
    collect_items(
        &file.items,
        &mut scan,
        &mut aliases,
        &mut defining,
        path,
        &mut errs,
    );
    check_inline_qualified_type_references(&defining, &mut errs);
    errs
}

/// FAIL CLOSED (cfg(test)): a serde-free struct is not known to be
/// unreachable from the wire graph, so item-level cfg(test) must fail too.
#[test]
fn fixture_cfg_test_on_struct_fails_scan() {
    let errs = fixture_scan_errors("mod m { #[cfg(test)] pub struct DbRequest { a: u32 } }");
    assert!(
        errs.iter().any(|e| {
            e.contains("fixture.rs") && e.contains("cfg") && e.contains("struct DbRequest")
        }),
        "failure must name the source path and struct shape, got: {errs:?}"
    );
}

/// FAIL CLOSED (cfg): cfg and cfg_attr on fields must both be reported by
/// the real collector with their source path and field shape.
#[test]
fn fixture_cfg_and_cfg_attr_on_fields_fail_scan() {
    for (attr, cfg_kind) in [
        ("#[cfg(test)]", "cfg"),
        ("#[cfg_attr(test, serde(default))]", "cfg_attr"),
    ] {
        let src = format!("mod m {{ pub struct DbRequest {{ {attr} a: u32 }} }}");
        let errs = fixture_scan_errors(&src);
        assert!(
            errs.iter().any(|e| {
                e.contains("fixture.rs") && e.contains(cfg_kind) && e.contains("DbRequest.a")
            }),
            "failure must name source path and field shape for {attr}, got: {errs:?}"
        );
    }
}

#[test]
fn fixture_cfg_gated_wire_type_fails_scan() {
    let src = "mod m { \
        #[cfg(feature = \"magic\")] \
        pub struct DbRequest { a: u32 } \
    }";
    let errs = fixture_scan_errors(src);
    assert!(
        !errs.is_empty(),
        "a cfg-gated wire type must fail the scan, got errors {errs:?}"
    );
    assert!(
        errs.iter().any(|e| e.contains("cfg")
            && e.contains("fixture.rs")
            && e.contains("struct DbRequest")),
        "failure must name the file and cfg shape, got: {errs:?}"
    );
}

// ---------------------------------------------------------------------------
// Unit tests for the completeness traversal itself (hand-built graphs)
// ---------------------------------------------------------------------------

#[test]
fn completeness_traversal_fails_on_a_missing_type() {
    // A → B → Missing: the closure MUST surface "Missing", so the
    // production completeness check would fail on this graph.
    let mut defs = BTreeMap::new();
    defs.insert(
        "A".to_string(),
        vec![("field b".to_string(), "B".to_string())],
    );
    defs.insert(
        "B".to_string(),
        vec![("field m".to_string(), "Missing".to_string())],
    );
    let reached = reachable(&["A"], &defs).expect("no malformed types");
    assert!(
        reached.contains("Missing"),
        "traversal must surface the undefined type `Missing`, got {reached:?}"
    );
    // the traversal itself is non-vacuous: it visits the intermediate edge
    assert!(
        reached.contains("B") && reached.contains("A"),
        "traversal must visit the roots and their members, got {reached:?}"
    );
}

#[test]
fn completeness_traversal_surfaces_unsupported_type_strings_with_context() {
    let mut defs = BTreeMap::new();
    defs.insert(
        "A".to_string(),
        vec![("field bad".to_string(), "#unsupported-type#".to_string())],
    );
    let err = reachable(&["A"], &defs).expect_err("unsupported type must fail");
    assert!(
        err.contains("A") && err.contains("field bad") && err.contains("#unsupported-type#"),
        "error must name the type and field, got: {err}"
    );
}

#[test]
fn completeness_traversal_on_a_fully_covered_graph_yields_only_defined_names() {
    // A → Vec<B1> and (B2, u32): independent leaves, plus primitive u32.
    let mut defs = BTreeMap::new();
    defs.insert(
        "A".to_string(),
        vec![
            ("field v".to_string(), "Vec<B1>".to_string()),
            ("field pair".to_string(), "(B2, u32)".to_string()),
        ],
    );
    defs.insert(
        "B1".to_string(),
        vec![("field x".to_string(), "u32".to_string())],
    );
    defs.insert(
        "B2".to_string(),
        vec![("field x".to_string(), "u32".to_string())],
    );
    let reached = reachable(&["A"], &defs).expect("no malformed types");
    for name in &reached {
        assert!(
            defs.contains_key(name) || PRIMITIVES.contains(&name.as_str()),
            "fully-covered graph must not reach undefined type `{name}`, got {reached:?}"
        );
    }
    assert!(
        reached.contains("B1") && reached.contains("B2"),
        "generic and tuple edges must resolve their distinct leaves, got {reached:?}"
    );
    assert!(
        reached.contains("u32"),
        "tuple element u32 must be reached, got {reached:?}"
    );
}

/// Exact qualified-path disambiguation fixture. Two source files deliberately
/// share `Target`; files live only under std::env::temp_dir, while their
/// scanner paths model `src/<fixture>/...`. The snapshot pins alpha, and the
/// typegraph's exact-path logic rejects beta and an absent pin.
#[test]
fn fixture_qualified_ambiguous_path_selects_exact_pinned_definition() {
    struct FixtureDir(PathBuf);
    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
    let dir_name = format!(
        "wire_dictionary_fixture_{}_{}",
        std::process::id(),
        NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
    );
    let fixture_dir = std::env::temp_dir().join(&dir_name);
    fs::create_dir(&fixture_dir).expect("create temporary fixture source directory");
    let _cleanup = FixtureDir(fixture_dir.clone());

    let root_src = format!(
        "pub struct DbRequest {{ target: crate::{dir_name}::alpha::Target }} pub struct DbResponse {{}}"
    );
    let alpha_src = "pub struct Target { selected: PinnedChild } pub struct PinnedChild {}";
    let beta_src = "pub struct Target { unselected: WrongChild } pub struct WrongChild {}";
    let fixture_path = PathBuf::from("src").join(&dir_name);
    let root_path = fixture_dir.join("root.fixture");
    let alpha_path = fixture_dir.join("alpha.fixture");
    let beta_path = fixture_dir.join("beta.fixture");
    fs::write(&root_path, &root_src).expect("write root fixture source");
    fs::write(&alpha_path, alpha_src).expect("write alpha fixture source");
    fs::write(&beta_path, beta_src).expect("write beta fixture source");

    let (scan, aliases, defining) = scan_sources(&[
        (fixture_path.join("beta.fixture"), beta_src),
        (fixture_path.join("alpha.fixture"), alpha_src),
        (fixture_path.join("root.fixture"), root_src.as_str()),
    ]);
    assert_eq!(defining["Target"].len(), 2);

    let mut types = BTreeMap::new();
    for name in [
        "DbRequest",
        "DbResponse",
        "Target",
        "PinnedChild",
        "WrongChild",
    ] {
        let mut snap = fixture_snap_type("struct", vec![]);
        if name == "Target" {
            snap.path = Some(format!("src/{dir_name}/alpha.fixture"));
        }
        types.insert(name.to_string(), snap);
    }
    let corpus = Corpus {
        scan,
        aliases,
        defining: defining.clone(),
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types,
        },
    };
    let target_pin = &corpus.snapshot.types["Target"];
    let selected = snapshot_pinned_path(target_pin, &defining["Target"])
        .expect("the snapshot's exact alpha path pin selects one definition");
    assert_eq!(selected, &fixture_path.join("alpha.fixture"));

    let allowed_heads = [
        "DbRequest",
        "DbResponse",
        "Target",
        "PinnedChild",
        "WrongChild",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let generic_aliases = BTreeSet::new();
    let qualified_target: syn::Type = syn::parse_str(&format!("crate::{dir_name}::alpha::Target"))
        .expect("fixture qualified type parses");
    let pinned_paths = BTreeMap::from([("Target".to_string(), selected.clone())]);
    let edges = syn_type_edges(
        &qualified_target,
        &allowed_heads,
        &generic_aliases,
        &defining,
        &pinned_paths,
    )
    .expect("the exact qualified path and matching snapshot pin must resolve");
    assert_eq!(edges, vec!["Target"]);
    let alpha_scan = scan_of(alpha_src);
    let beta_scan = scan_of(beta_src);
    assert_eq!(alpha_scan.0["Target"].fields[0].ty, "PinnedChild");
    assert_eq!(beta_scan.0["Target"].fields[0].ty, "WrongChild");

    let wrong_pin = BTreeMap::from([("Target".to_string(), fixture_path.join("beta.fixture"))]);
    let err = syn_type_edges(
        &qualified_target,
        &allowed_heads,
        &generic_aliases,
        &defining,
        &wrong_pin,
    )
    .expect_err("a qualified path resolving elsewhere than the pin must fail");
    assert!(
        err.contains(&format!("crate::{dir_name}::alpha::Target")) && err.contains("beta.fixture"),
        "wrong-pin error must name path and selected candidate: {err}"
    );

    let err = syn_type_edges(
        &qualified_target,
        &allowed_heads,
        &generic_aliases,
        &defining,
        &BTreeMap::new(),
    )
    .expect_err("an ambiguous qualified path without an exact pin must fail");
    assert!(
        err.contains(&format!("crate::{dir_name}::alpha::Target"))
            && err.contains("alpha.fixture")
            && err.contains("beta.fixture"),
        "no-pin error must name path and candidates: {err}"
    );
}

/// FINAL fixture test — the REAL checker verifies three independent leaves:
/// `Vec<B1>`, `(B2, u32)`, and `DbResponse.c: C`.
#[test]
fn fixture_real_checker_covers_independent_generic_and_tuple_edges() {
    let c = complete_fixture_corpus();
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("{e}"));
    check_completeness(&c).unwrap_or_else(|e| panic!("{e}"));
}
