//! Focused tests for `InsertOp.on_conflict` (atomic get-or-create) in
//! `execute_insert_tx`: typed validation refusals, get-or-create semantics
//! (new insert / committed owner / same-op duplicate), zero staging on
//! conflict, and `affected` counting only inserted rows.

use crate::TableManager;
use shamir_query_builder::write;
use shamir_query_builder::write::field_dictionary::{DictError, FieldResolver};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::mpack;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

/// Test scope: resolves builder spellings through the table's own interner
/// (lookup only — never interns).
struct TblScope<'a> {
    interner: &'a Interner,
}

impl FieldResolver for TblScope<'_> {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        self.interner
            .get_ind(name)
            .and_then(|key| shamir_query_types::read::FieldId::new(key.id()))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

async fn scope_of(tbl: &TableManager) -> TblScope<'_> {
    TblScope {
        interner: tbl.interner().get().await.unwrap(),
    }
}

/// Tx scope: resolves spellings through the tx's layered interner —
/// base dictionary first, then the tx overlay, touching NEW names into
/// the overlay exactly like the write path does.
struct TxScope<'a> {
    layered: shamir_tx::LayeredInterner<'a>,
}

impl FieldResolver for TxScope<'_> {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        self.layered
            .try_touch_sync(name)
            .ok()
            .and_then(shamir_query_types::read::FieldId::new)
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

async fn make_table() -> TableManager {
    let data: std::sync::Arc<dyn Store> = std::sync::Arc::new(InMemoryStore::new());
    let info: std::sync::Arc<dyn Store> = std::sync::Arc::new(InMemoryStore::new());
    TableManager::create("t".into(), data, info).await.unwrap()
}

async fn make_table_with_unique_name() -> TableManager {
    let tbl = make_table().await;
    tbl.create_unique_index("by_name", &["name"]).await.unwrap();
    tbl
}

async fn run_insert(
    tbl: &TableManager,
    tx_id: u64,
    op: &shamir_engine_query::query::write::InsertOp,
) -> Result<shamir_engine_query::query::write::WriteResult, DbError> {
    let mut tx = TxContext::new(TxId::new(tx_id), 0, u64::MAX, IsolationLevel::Snapshot);
    tbl.execute_insert_tx(op, &mut tx, true, None, &Actor::System, 0)
        .await
}

#[tokio::test]
async fn on_conflict_rejects_target_without_unique_index() {
    let tbl = make_table().await;
    let scope = scope_of(&tbl).await;
    // Intern the target field FIRST: otherwise the resolver would reject
    // `name` as a not-interned field before ever reaching the intended
    // no-ready-unique-index check, and this test would assert the wrong
    // refusal.
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();
    let op = write::insert("t")
        .row(write::doc().set("name", "a").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let err = run_insert(&tbl, 1, &op).await.unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m) if m.contains("ready unique index")),
        "expected ready-unique-index validation error, got {err:?}"
    );
}

/// Table with TWO disjoint unique indexes: `by_name` over [name] and
/// `by_city_zip` over [city, zip] — so a target that is a strict superset
/// of one or a strict subset of the other matches NO index exactly.
async fn make_table_with_name_and_city_zip() -> TableManager {
    let tbl = make_table().await;
    tbl.create_unique_index("by_name", &["name"]).await.unwrap();
    tbl.create_unique_index("by_city_zip", &["city", "zip"])
        .await
        .unwrap();
    tbl
}

#[tokio::test]
async fn on_conflict_rejects_target_not_exactly_unique_index_fields() {
    let tbl = make_table_with_name_and_city_zip().await;
    let scope = scope_of(&tbl).await;

    // Superset of `by_name` AND of `by_city_zip`: exact-set match with NO
    // ready unique index — rejected, with NO staged writes and NO counter
    // delta (the refusal is pure validation, nothing observable moves).
    let op = write::insert("t")
        .row(
            write::doc()
                .set("name", "a")
                .unwrap()
                .set("city", "n")
                .unwrap()
                .set("zip", "z")
                .unwrap(),
        )
        .on_conflict_select(&scope, ["name", "city", "zip"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(2), 0, u64::MAX, IsolationLevel::Snapshot);
    let err = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m) if m.contains("ready unique index")),
        "superset target must be rejected, got {err:?}"
    );
    assert!(
        !tx.write_set.contains_key(&tbl.table_token()),
        "rejected superset target must stage NOTHING"
    );
    assert!(
        !tx.counter_deltas.contains_key(&tbl.table_token()),
        "rejected superset target must not bump the counter"
    );

    // Subset of `by_city_zip` ([city] only), and disjoint from `by_name`:
    // matches NO ready unique index exactly — rejected, no writes.
    let op = write::insert("t")
        .row(
            write::doc()
                .set("city", "n")
                .unwrap()
                .set("zip", "z")
                .unwrap(),
        )
        .on_conflict_select(&scope, ["city"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(3), 0, u64::MAX, IsolationLevel::Snapshot);
    let err = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m) if m.contains("ready unique index")),
        "subset target must be rejected, got {err:?}"
    );
    assert!(
        !tx.write_set.contains_key(&tbl.table_token()),
        "rejected subset target must stage NOTHING"
    );
    assert!(
        !tx.counter_deltas.contains_key(&tbl.table_token()),
        "rejected subset target must not bump the counter"
    );
}

#[tokio::test]
async fn on_conflict_rejects_empty_target() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    let op = write::insert("t")
        .row(write::doc().set("name", "a").unwrap())
        .on_conflict_select(&scope, Vec::<String>::new())
        .unwrap()
        .build(&scope)
        .unwrap();
    let err = run_insert(&tbl, 12, &op).await.unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m) if m.contains("must be non-empty")),
        "empty target must be rejected, got {err:?}"
    );
}

#[tokio::test]
async fn on_conflict_rejects_duplicate_target_field() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    let op = write::insert("t")
        .row(write::doc().set("name", "a").unwrap())
        .on_conflict_select(&scope, ["name", "name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let err = run_insert(&tbl, 13, &op).await.unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m) if m.contains("duplicate field")),
        "duplicate target field must be rejected, got {err:?}"
    );
}

#[tokio::test]
async fn on_conflict_rejects_record_missing_target_field() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    // Intern the non-target field first: the resolver refuses unregistered
    // spellings at build time, before the missing-target check can run.
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("other")
        .unwrap();
    tbl.interner().persist().await.unwrap();
    let op = write::insert("t")
        .row(write::doc().set("other", 1).unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let err = run_insert(&tbl, 4, &op).await.unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m) if m.contains("missing target field")),
        "missing target field must be rejected, got {err:?}"
    );
}

/// FK1 §8: `on_conflict` together with `records_idmsgpack` is now SUPPORTED
/// (the old pass-through rejection is gone): the target-field presence check
/// runs on the id-keyed bytes and the get-or-create probe still applies.
#[tokio::test]
async fn on_conflict_accepts_records_idmsgpack() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    // Encode one id-keyed storage record through the normal builder lane,
    // then feed the raw BIN back in through the `row_idmsgpack` pass-through
    // so this exercises the §8 records_idmsgpack path end to end.
    let probe = write::insert("t")
        .row(write::doc().set("name", "a").unwrap())
        .build(&scope)
        .unwrap();
    let bytes = probe.records_idmsgpack[0].clone();
    assert!(!bytes.is_empty(), "probe row must encode to a BIN record");
    let op = write::insert("t")
        .row_idmsgpack(bytes)
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let result = run_insert(&tbl, 5, &op).await.unwrap();
    assert_eq!(result.affected, 1, "absent candidate must be inserted");
    assert_eq!(result.records.len(), 1);
}

#[tokio::test]
async fn on_conflict_select_inserts_new_row() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    let op = write::insert("t")
        .row(write::doc().set("name", "fresh").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(6), 0, u64::MAX, IsolationLevel::Snapshot);
    let result = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(result.affected, 1, "new row must count as affected");
    assert_eq!(result.records.len(), 1);
    assert!(
        tx.write_set.contains_key(&tbl.table_token()),
        "fresh row must be staged"
    );
}

#[tokio::test]
async fn on_conflict_select_returns_committed_owner_without_staging() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    // Seed a COMMITTED owner through the plain non-tx insert path.
    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let mut seed = new_map();
    seed.insert(name_key.clone(), InnerValue::Str("taken".into()));
    let owner = tbl.insert(&InnerValue::Map(seed)).await.unwrap();

    let op = write::insert("t")
        .row(write::doc().set("name", "taken").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(7), 0, u64::MAX, IsolationLevel::Snapshot);
    let result = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(
        result.affected, 0,
        "conflict-resolved insert must NOT count as affected"
    );
    assert_eq!(result.records.len(), 1, "the existing row is returned");
    assert_eq!(
        result.records[0].id,
        Some(owner),
        "the existing row's id must be returned"
    );
    assert!(
        !tx.write_set.contains_key(&tbl.table_token()),
        "conflict-resolved insert must stage NOTHING"
    );
    assert!(
        !tx.counter_deltas.contains_key(&tbl.table_token()),
        "conflict-resolved insert must not bump the counter"
    );
}

#[tokio::test]
async fn on_conflict_select_same_op_duplicate_resolves_first_staged_row() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    let op = write::insert("t")
        .rows([
            write::doc().set("name", "dup").unwrap(),
            write::doc().set("name", "dup").unwrap(),
        ])
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(8), 0, u64::MAX, IsolationLevel::Snapshot);
    let result = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(result.affected, 1, "only the FIRST row is inserted");
    assert_eq!(result.records.len(), 2, "both rows get a result, in order");
    assert_eq!(
        result.records[0].id, result.records[1].id,
        "the second row must resolve to the first row's staged id"
    );
}

#[tokio::test]
async fn on_conflict_select_projection_applies_to_existing_row() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let mut seed = new_map();
    seed.insert(name_key, InnerValue::Str("proj".into()));
    let owner = tbl.insert(&InnerValue::Map(seed)).await.unwrap();

    let op = write::insert("t")
        .row(write::doc().set("name", "proj").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .returning_fields(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(9), 0, u64::MAX, IsolationLevel::Snapshot);
    let result = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(result.records[0].id, Some(owner));
    let fields = &result.records[0].fields;
    let map = match fields {
        shamir_types::types::value::QueryValue::Map(map) => map,
        other => panic!("projected row must be a map, got {other:?}"),
    };
    assert!(
        map.contains_key("name") && map.len() == 1,
        "projection must restrict the existing row to [name], got {fields:?}"
    );
}

#[tokio::test]
async fn on_conflict_unknown_candidate_field_is_reflected_and_leaves_no_interner_trace() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;

    // A brand-new NON-target candidate field cannot be expressed through the
    // public textual builder (it would be refused at build time — unknown
    // spelling) and, per §C, an unregistered ID is an ADMISSION error on the
    // engine side too. Encode the candidate directly with an unknown field id
    // and assert the contract-positive outcome: the whole op fails closed at
    // preflight, and NOTHING is registered or staged.
    let name_fid = scope.field("name").unwrap();
    let unknown_raw: u64 = 99_999_999;
    let unknown_fid = shamir_query_types::read::FieldId::new(unknown_raw).unwrap();
    let mut row = new_map();
    row.insert(
        name_fid,
        shamir_query_types::write::DVal::String("taken2".into()),
    );
    row.insert(unknown_fid, shamir_query_types::write::DVal::Int(1));
    let bytes =
        shamir_query_types::wire::codec::wire_encode(&shamir_query_types::write::DVal::Map(row))
            .unwrap();
    let op = write::insert("t")
        .row_idmsgpack(bytes)
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(10), 0, u64::MAX, IsolationLevel::Snapshot);
    let err = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m) if m.contains("unresolved interner key")),
        "unknown candidate field id must fail closed at preflight, got {err:?}"
    );
    assert!(
        !tx.write_set.contains_key(&tbl.table_token()),
        "no staging for the rejected candidate"
    );
    assert!(
        !tx.counter_deltas.contains_key(&tbl.table_token()),
        "no counter delta for the rejected candidate"
    );
    assert!(
        tx.interner_deltas.is_empty(),
        "no WAL interner delta for the rejected candidate"
    );
    let interner = tbl.interner().get().await.unwrap();
    assert!(
        interner.get_ind("brand_new_field").is_none(),
        "the non-target candidate spelling must NOT be interned"
    );
    assert!(
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(unknown_raw))
            .is_none(),
        "the unknown candidate field ID must NOT be registered"
    );
}

#[tokio::test]
async fn on_conflict_select_returns_overlay_field_from_prior_staged_row() {
    let tbl = make_table_with_unique_name().await;
    // FK1 §A/§C: record field ids are published repo dictionary ids, never a
    // transaction-private overlay id. Register `notes` in the table's base
    // dictionary before either op is built so the staged bytes carry a
    // resolvable id.
    {
        let interner = tbl.interner().get().await.unwrap();
        interner.touch_ind("notes").unwrap();
        tbl.interner().persist().await.unwrap();
    }
    let mut tx = TxContext::new(TxId::new(12), 0, u64::MAX, IsolationLevel::Snapshot);

    // Op 1 stages a row carrying the registered `notes` field.
    let op1 = {
        let interner = tbl.interner().get().await.unwrap();
        let tx_scope = TxScope {
            layered: shamir_tx::LayeredInterner::Layered {
                base: interner,
                overlay: &tx.interner_overlay,
                next_overlay_id: &tx.next_overlay_id,
            },
        };
        write::insert("t")
            .row(
                write::doc()
                    .set("name", "overlay-prev")
                    .unwrap()
                    .set("notes", "staged value")
                    .unwrap(),
            )
            .build(&tx_scope)
            .unwrap()
    };
    let first = tbl
        .execute_insert_tx(&op1, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();
    let staged_id = first.records[0].id;
    let first_fields = match &first.records[0].fields {
        shamir_types::types::value::QueryValue::Map(map) => map,
        other => panic!("inserted row must be a map, got {other:?}"),
    };
    assert_eq!(first_fields.get("notes"), Some(&mpack!("staged value")));
    let notes_id = {
        let interner = tbl.interner().get().await.unwrap();
        interner
            .get_ind("notes")
            .expect("notes registered in the base dictionary")
            .id()
    };
    assert!(
        notes_id < shamir_tx::OVERLAY_ID_BASE,
        "notes must resolve to a published base id, got {notes_id}"
    );
    assert!(
        tx.interner_overlay
            .read_sync("notes", |_, id| *id)
            .is_none(),
        "registered field resolves from the base dictionary, not a tx overlay id"
    );

    // Op 2 resolves the duplicate through the prior staged row's bytes and
    // returns that row's registered `notes` field (id-selected RETURNING).
    let op2 = {
        let interner = tbl.interner().get().await.unwrap();
        let tx_scope = TxScope {
            layered: shamir_tx::LayeredInterner::Layered {
                base: interner,
                overlay: &tx.interner_overlay,
                next_overlay_id: &tx.next_overlay_id,
            },
        };
        write::insert("t")
            .row(write::doc().set("name", "overlay-prev").unwrap())
            .on_conflict_select(&tx_scope, ["name"])
            .unwrap()
            .returning_fields(&tx_scope, ["notes"])
            .unwrap()
            .build(&tx_scope)
            .unwrap()
    };
    let second = tbl
        .execute_insert_tx(&op2, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(second.records[0].id, staged_id);
    let fields = match &second.records[0].fields {
        shamir_types::types::value::QueryValue::Map(map) => map,
        other => panic!("projected row must be a map, got {other:?}"),
    };
    assert_eq!(fields.get("notes"), Some(&mpack!("staged value")));
}

#[tokio::test]
async fn on_conflict_select_sees_previous_op_staged_row_in_same_tx() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    let mut tx = TxContext::new(TxId::new(11), 0, u64::MAX, IsolationLevel::Snapshot);

    // Op 1: a PLAIN insert staged earlier in the SAME tx.
    let op1 = write::insert("t")
        .row(write::doc().set("name", "prev").unwrap())
        .build(&scope)
        .unwrap();
    let first = tbl
        .execute_insert_tx(&op1, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();
    let staged_id = first.records[0].id;

    // Op 2: on_conflict insert of the same target value — must resolve to
    // op 1's staged row via `tx.unique_guards` (the committed probe cannot
    // see it), staging NOTHING extra.
    let op2 = write::insert("t")
        .row(write::doc().set("name", "prev").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let second = tbl
        .execute_insert_tx(&op2, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(
        second.affected, 0,
        "staged owner must not count as affected"
    );
    assert_eq!(
        second.records[0].id, staged_id,
        "must return the earlier op's staged row id"
    );
    assert_eq!(
        *tx.counter_deltas.get(&tbl.table_token()).unwrap(),
        1,
        "counter must reflect ONLY op 1's insert"
    );
}

/// B.4 — a target whose ONLY backing is a REGULAR (non-unique) index is a
/// typed refusal naming the missing unique index (DDL's
/// `validate_unique_indexes` accepts regular indexes via
/// `find_single_field_index`, so a declarative `unique` rule can sit on a
/// regular-only field — the write path must NOT admit it as a conflict
/// target).
#[tokio::test]
async fn on_conflict_rejects_target_backed_only_by_regular_index() {
    let tbl = make_table().await;
    let scope = scope_of(&tbl).await;
    tbl.create_index("by_name_regular", &["name"])
        .await
        .unwrap();
    let op = write::insert("t")
        .row(write::doc().set("name", "a").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(31), 0, u64::MAX, IsolationLevel::Snapshot);
    let err = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m)
            if m.contains("REGULAR index 1")
                && m.contains("requires a ready UNIQUE index")),
        "expected regular-index typed refusal, got {err:?}"
    );
    assert!(
        !tx.write_set.contains_key(&tbl.table_token()),
        "refusal must stage NOTHING"
    );
}

/// B.1 — stage-time contract of an on_conflict insert whose target key a
/// plain insert commits AFTER the stage-time lookup: the Phase-A probe runs
/// against committed state under `unique_write_lock`, and at probe time the
/// key is still absent, so the op stages a FRESH insert (`affected = 1`,
/// staged id, one write_set entry) — never a stage-time `DuplicateKey`. The
/// commit pipeline (and its commit-time unique re-validation that rejects
/// the staged tx) lives in the engine crate; the commit-race coverage is
/// `shamir-engine`
/// `tx/tests/preparation/claims/base_index_tx_tests.rs::
/// on_conflict_commit_races_plain_insert_without_duplicate_rows`. This test
/// pins the engine-table-side half: the stage-time result is produced before
/// any commit, the plain insert of the SAME key commits cleanly afterwards,
/// and the committed table holds exactly ONE row (the staged row is
/// invisible until a commit lands it).
#[tokio::test]
async fn on_conflict_stage_time_result_with_committed_plain_insert_of_same_key() {
    let tbl = std::sync::Arc::new(make_table_with_unique_name().await);
    let scope = scope_of(&tbl).await;

    // Stage the on_conflict op FIRST: the probe sees no committed owner.
    let op = write::insert("t")
        .row(write::doc().set("name", "raced").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(32), 0, u64::MAX, IsolationLevel::Snapshot);
    let staged = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .expect("stage-time lookup proves the key absent; staging must succeed");
    assert_eq!(
        staged.affected, 1,
        "no committed owner at stage time: one row staged"
    );
    assert_eq!(
        staged.records.len(),
        1,
        "return_result carries the staged row"
    );
    assert!(
        staged.records[0].id.is_some(),
        "staged insert returns its allocated id"
    );
    assert_eq!(
        staged.records[0].fields,
        shamir_types::types::value::QueryValue::Map({
            let mut m = new_map();
            m.insert("name".to_string(), "raced".into());
            m
        }),
        "stage-time insert result carries the resolved row"
    );
    assert!(
        tx.write_set.contains_key(&tbl.table_token()),
        "the insert is STAGED, not committed"
    );

    // The plain insert of the SAME key commits after the stage-time lookup:
    // committed state still lacks the key (the staged row is invisible), so
    // its committed-state unique validation passes.
    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let mut row = new_map();
    row.insert(name_key, InnerValue::Str("raced".into()));
    tbl.insert(&InnerValue::Map(row))
        .await
        .expect("plain insert of the same key commits after the stage-time lookup");

    // The staged on_conflict row is invisible to committed reads: exactly
    // one row (the plain insert's) is committed.
    assert_eq!(
        tbl.count().await.unwrap(),
        1,
        "exactly one committed row after the plain insert"
    );
}

/// D2 — a composite unique index over a NESTED path (`profile.email`) is
/// NEVER matched (and never flattened) against a top-level target field set
/// [`"profile"`, `"email"`]: the D2 rule skips every definition whose path
/// items are not single-segment, so the target resolves to the typed
/// no-ready-unique-index refusal with ZERO staging (the nested index cannot
/// arbitrate a conflict keyed by top-level fields).
#[tokio::test]
async fn on_conflict_rejects_target_matching_nested_composite_unique_index() {
    let tbl = make_table().await;
    let scope = scope_of(&tbl).await;
    tbl.create_unique_index("by_profile_email", &["profile.email"])
        .await
        .unwrap();
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("profile")
        .unwrap();
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("email")
        .unwrap();
    let op = write::insert("t")
        .row(
            write::doc()
                .set_dval(
                    "profile",
                    write::doc()
                        .set("email", "a@x")
                        .unwrap()
                        .build(&scope)
                        .unwrap(),
                )
                .set("email", "top@x")
                .unwrap(),
        )
        .on_conflict_select(&scope, ["profile", "email"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(33), 0, u64::MAX, IsolationLevel::Snapshot);
    let err = tbl
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m)
            if m.contains("not exactly the field set of a ready unique index")
                && !m.contains("by_profile_email")),
        "expected nested-composite typed refusal, got {err:?}"
    );
    assert!(
        !tx.write_set.contains_key(&tbl.table_token()),
        "refusal must stage NOTHING"
    );
}

/// The on_conflict branch is NOT a weaker lane: a pre-encoded record whose
/// target field value is an executable EXT +1 node is refused by the same
/// table-layer literal guard, even though the target field is present (the
/// lens collapses ext to Bin, so the presence check passes).
#[tokio::test]
async fn on_conflict_refuses_executable_value_in_preencoded_record() {
    let tbl = make_table_with_unique_name().await;
    let scope = scope_of(&tbl).await;
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();
    let name_id = scope.field("name").unwrap().get();
    let mut map = shamir_types::types::common::TMap::default();
    map.insert(
        shamir_query_types::read::FieldId::new(name_id).unwrap(),
        shamir_query_types::write::DVal::Executable(
            shamir_query_types::filter::FilterValue::Param {
                slot: shamir_query_types::read::BindingSlot(0),
            },
        ),
    );
    let hostile =
        shamir_query_types::wire::codec::wire_encode(&shamir_query_types::write::DVal::Map(map))
            .unwrap();
    let mut op = write::insert("t")
        .row(write::doc().set("name", "a").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    op.records_idmsgpack
        .push(serde_bytes::ByteBuf::from(hostile));
    let err = run_insert(&tbl, 90, &op).await.unwrap_err();
    assert!(
        matches!(&err, DbError::Validation(m)
            if m.contains("executable operand") && m.contains(&name_id.to_string())),
        "expected a typed executable-operand refusal, got {err:?}"
    );
}

/// The target is resolved before DDL is held off: an index created again under
/// the name on other fields must not arbitrate the insert.
#[tokio::test]
async fn on_conflict_refuses_a_target_whose_index_was_created_again() {
    let tbl = make_table_with_unique_name().await;
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();
    let scope = scope_of(&tbl).await;
    let op = write::insert("t")
        .row(write::doc().set("name", "a").unwrap())
        .on_conflict_select(&scope, ["name"])
        .unwrap()
        .build(&scope)
        .unwrap();
    let target = tbl.resolve_on_conflict_target(&op).unwrap().unwrap();
    tbl.check_conflict_target_current(&target).unwrap();

    tbl.drop_unique_index("by_name", None).await.unwrap();
    tbl.create_unique_index("by_name", &["other"])
        .await
        .unwrap();

    assert!(matches!(
        tbl.check_conflict_target_current(&target),
        Err(DbError::Validation(_))
    ));
}
