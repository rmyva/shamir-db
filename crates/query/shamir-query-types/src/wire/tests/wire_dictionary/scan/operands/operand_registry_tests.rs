//! Registry-completeness tests for the operand-slot table: every reachable
//! source dynamic edge of the admitted type graph — `QueryValue` AND
//! `FilterValue` slots alike — is classified; stale
//! rows, synthetic unclassified edges and in-memory synthetic trailing
//! source fields fail — all through the SAME live discovery walk and checker
//! (`check_operand_registry` / its source-override variant).

use std::collections::BTreeMap;

use super::operand_edges::{
    check_operand_registry, check_operand_registry_with_overrides, scan_entries_from_source,
};
use super::operand_registry::{operand_registry, SlotClass};

/// COMPLETENESS: the committed table classifies exactly the set of edges
/// derived from the crate SOURCE of the reachable type graph — nothing
/// missing, nothing extra.
#[test]
fn operand_registry_covers_every_reachable_dynamic_edge() {
    check_operand_registry(operand_registry()).unwrap_or_else(|error| panic!("{error}"));
}

/// STALE-ENTRY NEGATIVE: a row naming an edge that no longer exists in the
/// reachable source graph fails the checker.
#[test]
fn stale_operand_registry_row_is_rejected() {
    let mut rows: BTreeMap<String, SlotClass> = operand_registry().clone();
    rows.insert("RemovedOp.some_value".to_owned(), SlotClass::Literal);
    let error = check_operand_registry(&rows)
        .expect_err("a stale registry row must fail the shared checker");
    assert!(
        error.contains("stale operand-registry row `RemovedOp.some_value`"),
        "checker must name the stale row, got: {error}"
    );
}

/// UNCLASSIFIED-EDGE NEGATIVE: a synthetic control that drops a real
/// derived edge from the table leaves it unclassified and fails the same
/// checker. The dropped edge is a REAL FilterValue edge (`Filter.Eq.value`)
/// so the control proves the checker also guards the filter-grammar side,
/// not just the QueryValue slots.
#[test]
fn unclassified_operand_edge_is_rejected() {
    let mut rows: BTreeMap<String, SlotClass> = operand_registry().clone();
    let removed = rows
        .remove("Filter.Eq.value")
        .expect("Filter.Eq.value must be a classified row");
    let error = check_operand_registry(&rows)
        .expect_err("a derived edge without a registry row must fail the shared checker");
    assert!(
        error.contains("unclassified operand edge `Filter.Eq.value`"),
        "checker must name the unclassified edge, got: {error}"
    );
    // The synthetic control only removed the row; the classification itself
    // is unchanged and still enforced by the completeness test above.
    assert_eq!(removed, SlotClass::Executable);
}

/// In-memory synthetic-source fixture: a small `InsertedRecord`-shaped DTO
/// that RETAINS the currently registered `fields: QueryValue` member and
/// APPENDS two trailing operand-carrying members: one through nested
/// wrappers and one spelled with a raw identifier (`r#QueryValue`). The
/// snapshot tolerates append-only trailing source fields (`type_checks.rs`),
/// so only a SOURCE-driven enumeration can discover them — the exact gap this
/// fixture exercises. No fixture file: the source is parsed in memory by the
/// real scan machinery.
const SYNTHETIC_INSERTED_RECORD_SOURCE: &str = r#"
pub struct InsertedRecord {
    pub id: Option<RecordId>,
    pub fields: QueryValue,
    pub trailing_operand: Option<Vec<Box<QueryValue>>>,
    pub trailing_raw_operand: Option<r#QueryValue>,
}
"#;

/// SYNTHETIC TRAILING-FIELD NEGATIVE: the synthetic source REPLACES the real
/// source entry of `InsertedRecord` inside the very discovery walk the
/// completeness test runs (reachability and the snapshot entry stay the real
/// ones, so the snapshot does not pin the new members). The appended trailing
/// operand fields — one nested by exact type-path segment, one written with a
/// raw identifier — are discovered and fail the shared checker with EXACTLY
/// those two unclassified edges and no other diagnostic (the retained
/// `fields: QueryValue` member stays classified by the real registry row).
#[test]
fn synthetic_trailing_operand_fields_are_the_only_unclassified_edges() {
    let overrides = scan_entries_from_source(SYNTHETIC_INSERTED_RECORD_SOURCE)
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(
        overrides.contains_key("InsertedRecord"),
        "the synthetic source must define the InsertedRecord entry it overrides"
    );
    let error = check_operand_registry_with_overrides(operand_registry(), &overrides)
        .expect_err("newly appended trailing operand fields must fail the shared checker");
    let expected = [
        "operand-registry classification is incomplete or stale:",
        "unclassified operand edge `InsertedRecord.trailing_operand`: no registry row",
        "unclassified operand edge `InsertedRecord.trailing_raw_operand`: no registry row",
    ]
    .join("\n");
    assert_eq!(
        error, expected,
        "the checker must report exactly the two trailing-edge diagnostics, got: {error}"
    );
    // The same walk without the override is clean: the failure above comes
    // from the replaced source entry alone.
    check_operand_registry(operand_registry()).unwrap_or_else(|error| panic!("{error}"));
}

/// Round SW6a (#459): the subscription record rows' key/value members are
/// LITERAL edges — registered outside the dynamic operand grammar. Their
/// Rust type is the shamir-types value cell `Value<String>` (the
/// `QueryValue` alias target), whose segment name is neither `QueryValue`
/// nor `FilterValue`, so the source-driven operand walk yields NO edge for
/// them; the pin below fails if a subscription member ever starts carrying
/// a dynamic operand type (or if the walk starts matching the alias
/// target), keeping user record data outside the marker-recognizer path.
#[test]
fn subscription_record_members_stay_literal_outside_the_operand_registry() {
    let derived = super::operand_edges::derive_operand_edges()
        .unwrap_or_else(|error| panic!("operand-edge derivation failed: {error}"));
    const SUBSCRIPTION_OWNERS: &[&str] = &[
        "SubscriptionPush",
        "SubscriptionData",
        "SubscriptionResultValue",
        "SubscribeGrant",
        "UnsubscribeGrant",
        "SubscriptionRecord",
        "SubscriptionKeyRecord",
        "ReactiveError",
    ];
    for owner in SUBSCRIPTION_OWNERS {
        let leaked: Vec<&String> = derived
            .iter()
            .filter(|edge| edge.starts_with(&format!("{owner}.")))
            .collect();
        assert!(
            leaked.is_empty(),
            "subscription owner {owner} must stay outside the dynamic operand grammar, got {leaked:?}"
        );
        assert!(
            !operand_registry()
                .keys()
                .any(|edge| edge.starts_with(&format!("{owner}."))),
            "subscription owner {owner} must have no operand-registry row"
        );
    }
    // The grant path itself (`QueryResult.value`) is a typed
    // `Option<QueryResultValue>` now, not a dynamic operand slot: neither the
    // derived edge set nor the registry may classify anything under
    // `QueryResult.`, and no grant-union member ever becomes an operand slot.
    assert!(
        !derived.iter().any(|edge| edge.starts_with("QueryResult.")),
        "the typed grant slot must stay outside the dynamic operand grammar, got {derived:?}"
    );
    assert!(
        !operand_registry()
            .keys()
            .any(|edge| edge.starts_with("QueryResult.")),
        "the grant slot itself must have no operand-registry row"
    );
}
