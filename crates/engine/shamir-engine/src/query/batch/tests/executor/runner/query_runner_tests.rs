//! Tests for the `QueryRunner` struct (tx: None path).

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::batch::{BatchLimits, EdgeKind};
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::common::new_map;

use crate::query::batch::query_runner::build_resolved_refs;
use crate::query::batch::tests::executor::common::default_repo_scope;
use crate::query::batch::{ExecScope, QueryRunner};
use crate::query::read::{QueryRecord, QueryResult};

use super::super::common::setup_resolver;

/// Field scope built from the REAL `users` table interner: every spelling the
/// test writes or queries is touched there first, so builder-issued `FieldId`s
/// match the ids the repo actually registers (persisted for the encode path).
async fn users_interner_scope(
    repo: &crate::repo::RepoInstance,
    names: &[&str],
) -> Rc<LocalFieldDictionary> {
    let tbl = repo.get_table("users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in names {
        let id = match interner.touch_ind(name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    tbl.interner().persist().await.unwrap();
    Rc::new(dict)
}

fn repo_of(resolver: &super::super::common::TestResolver) -> crate::repo::RepoInstance {
    resolver.db.get_repo(&resolver.repo).unwrap()
}

/// A fresh query bound to the interner-sourced dictionary scope.
fn q(table: &str, scope: Rc<dyn FieldResolver>) -> Query {
    Query::from(table).with_scope(scope)
}

// ============================================================================
// QueryRunner struct — tx: None path
// ============================================================================

#[tokio::test]
async fn test_query_runner_none_tx_insert_and_read() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let repo = repo_of(&resolver);
    let scope = users_interner_scope(&repo, &["name", "age"]).await;

    // Insert via QueryRunner with tx: None
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins",
        write::insert("users").row(doc().set("name", "Eve").unwrap().set("age", 28).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let insert_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    let insert_entry = insert_req.queries.get(&OpSlot(0)).unwrap().clone();
    let empty_params = new_map();
    let empty_refs = new_map();
    let mut runner = QueryRunner {
        resolver: &resolver,
        admin: None,
        invoker: None,
        tx: None,
        actor: Actor::System,
        db_name: "test",
        depth: 0,
        params: &empty_params,
        scope: &ExecScope::from_duration(&BatchLimits::default(), std::time::Duration::MAX),
        pending_shape: None,
    };
    let result = runner
        .run_with_wait("ins", &insert_entry, &empty_refs, None)
        .await
        .unwrap();
    assert_eq!(result.records.len(), 1);

    // Read via QueryRunner with tx: None
    let mut b = Batch::new();
    b.id(2);
    b.try_query("q", q("users", scope.clone())).unwrap();
    let read_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    let read_entry = read_req.queries.get(&OpSlot(0)).unwrap().clone();
    let empty_params2 = new_map();
    let empty_refs2 = new_map();
    let mut runner = QueryRunner {
        resolver: &resolver,
        admin: None,
        invoker: None,
        tx: None,
        actor: Actor::System,
        db_name: "test",
        depth: 0,
        params: &empty_params2,
        scope: &ExecScope::from_duration(&BatchLimits::default(), std::time::Duration::MAX),
        pending_shape: None,
    };
    let result = runner
        .run_with_wait("q", &read_entry, &empty_refs2, None)
        .await
        .unwrap();
    assert_eq!(result.records.len(), 1);
}

// ============================================================================
// Local write rows — accounting.rs maps them via QueryRecord::from(InsertedRecord)
// ============================================================================

/// INSERT…RETURNING with `ResultEncoding::Id` on the local runner:
///
/// Wire mode is OFF here — the `WireModeGuard` is private to
/// `shamir_query_types::wire::codec` and is only entered inside
/// `wire_encode`/`wire_decode`, so no public API lets a test drive
/// `QueryRunner` under wire mode. Consequently
/// `write_result_to_query_result_with_encoding`
/// (`control/receipts/accounting.rs`, `is_wire_mode()` branch) always takes
/// the LOCAL branch and maps each write row through
/// `QueryRecord::from(InsertedRecord)` — regardless of the negotiated
/// `ResultEncoding`. Only wire mode yields numeric `Full`/`Result` rows;
/// that boundary belongs to CI's wire-encode coverage, not invented here.
#[tokio::test]
async fn insert_returning_local_rows_are_inserted_records() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let repo = repo_of(&resolver);
    let scope = users_interner_scope(&repo, &["name", "age", "city"]).await;

    // --- Id path: INSERT with ResultEncoding::Id ---
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins_id",
        write::insert("users").row(
            doc()
                .set("name", "Alice")
                .unwrap()
                .set("age", 30_i64)
                .unwrap()
                .set("city", "NYC")
                .unwrap(),
        ),
        scope.as_ref(),
    )
    .unwrap();
    let insert_req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };
    let insert_entry = insert_req.queries.get(&OpSlot(0)).unwrap().clone();
    let empty_params = new_map();
    let empty_refs = new_map();
    let mut runner = QueryRunner {
        resolver: &resolver,
        admin: None,
        invoker: None,
        tx: None,
        actor: Actor::System,
        db_name: "test",
        depth: 0,
        params: &empty_params,
        scope: &ExecScope::from_duration(&BatchLimits::default(), std::time::Duration::MAX),
        pending_shape: None,
    };
    let result_id = runner
        .run_with_wait("ins_id", &insert_entry, &empty_refs, None)
        .await
        .unwrap();

    // Must have exactly one RETURNING record.
    assert_eq!(result_id.records.len(), 1, "expected 1 RETURNING record");

    // Local runner (wire mode off): the row is the write-record shape
    // (`Inserted`), even under ResultEncoding::Id — encoding only decides
    // the wire serialization, not the local QueryRecord variant.
    let record = match &result_id.records[0] {
        QueryRecord::Inserted(rec) => rec.clone(),
        other => {
            panic!("local INSERT RETURNING must yield Inserted, got {other:?}")
        }
    };

    // The local Name-keyed fields must round-trip unchanged.
    assert_eq!(
        record.fields.get("name").and_then(|v| v.as_str()),
        Some("Alice"),
        "Inserted record must contain name=Alice"
    );
    assert_eq!(
        record.fields.get("age").and_then(|v| v.as_i64()),
        Some(30),
        "Inserted record must contain age=30"
    );
    assert_eq!(
        record.fields.get("city").and_then(|v| v.as_str()),
        Some("NYC"),
        "Inserted record must contain city=NYC"
    );
}

// ============================================================================
// build_resolved_refs — edge provenance (task #628 — Epic01/A)
// ============================================================================

/// An `Explicit`-only edge (pure `after`, no `$query`) must NOT contribute
/// its alias's result to `resolved_refs` — `after` is ordering only, never
/// a data-access grant.
#[test]
fn build_resolved_refs_excludes_explicit_only_edge() {
    // Slot keys are the request-local `OpSlot` batch slot the helpers key on
    // (`helpers.rs`: `TMap<OpSlot, QueryResult>` / `TMap<OpSlot, EdgeKind>`).
    let slot = OpSlot(1);
    let mut all_results: shamir_types::types::common::TMap<OpSlot, QueryResult> = new_map();
    all_results.insert(slot, QueryResult::records_only(vec![]));

    let mut provenance: shamir_types::types::common::TMap<OpSlot, EdgeKind> = new_map();
    provenance.insert(slot, EdgeKind::Explicit);

    let refs = build_resolved_refs(&all_results, Some(&provenance));
    assert!(
        refs.is_empty(),
        "Explicit-only edge must not leak its alias's result into resolved_refs"
    );
}

/// A `DataFlow` edge (real `$query` ref) DOES contribute its alias's result.
#[test]
fn build_resolved_refs_includes_dataflow_edge() {
    // Request-local slot key, mirroring `helpers.rs`'s `TMap<OpSlot, _>` helpers.
    let slot = OpSlot(1);
    let mut all_results: shamir_types::types::common::TMap<OpSlot, QueryResult> = new_map();
    all_results.insert(slot, QueryResult::records_only(vec![]));

    let mut provenance: shamir_types::types::common::TMap<OpSlot, EdgeKind> = new_map();
    provenance.insert(slot, EdgeKind::DataFlow);

    let refs = build_resolved_refs(&all_results, Some(&provenance));
    assert!(
        refs.contains_key(&slot),
        "DataFlow edge must resolve its alias's result"
    );
}

/// A `Both` edge (after + $query on the same alias) still resolves — the
/// `after` half is redundant ordering, but the real `$query` half still
/// grants data access.
#[test]
fn build_resolved_refs_includes_both_edge() {
    // Request-local slot key, mirroring `helpers.rs`'s `TMap<OpSlot, _>` helpers.
    let slot = OpSlot(1);
    let mut all_results: shamir_types::types::common::TMap<OpSlot, QueryResult> = new_map();
    all_results.insert(slot, QueryResult::records_only(vec![]));

    let mut provenance: shamir_types::types::common::TMap<OpSlot, EdgeKind> = new_map();
    provenance.insert(slot, EdgeKind::Both);

    let refs = build_resolved_refs(&all_results, Some(&provenance));
    assert!(
        refs.contains_key(&slot),
        "Both edge must still resolve its alias's result (real DataFlow half)"
    );
}
