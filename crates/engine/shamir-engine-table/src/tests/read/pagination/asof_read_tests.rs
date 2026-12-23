//!
//! T4-asof — `AsOf` point-in-time temporal read tests.
//!
//! Validates that `ReadQuery { temporal: AsOf(At) }` returns the table
//! state as it existed at the given version, that records not yet created
//! at that version are excluded, that the WHERE filter runs on the as-of
//! values (not current values), that `AsOf(Timestamp)` resolves or errors
//! clearly, and that `Latest` / `History` paths are unaffected.

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_collections::TFxMap;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::batch::ResultEncoding;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    At, OrderBy, OutputSlot, Pagination, QueryRecord, ReadQuery, Temporal,
};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::RecordKey;
use shamir_storage::types::Store;
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

// ─────────────────────────────────────────────────────────────────────────────
// Helpers (mirror history_read_tests.rs)
// ─────────────────────────────────────────────────────────────────────────────

async fn make_mvcc_table() -> (TableManager, Arc<MvccStore>) {
    let (tbl, mvcc, _gate) = make_mvcc_table_with_gate().await;
    (tbl, mvcc)
}

/// Like [`make_mvcc_table`], but also returns the [`RepoTxGate`] directly —
/// needed by tests that must pin a live snapshot (`gate.open_snapshot()`)
/// the way a cursor does, since `MvccStore` does not expose its gate back
/// out (it is `pub(super)` inside `shamir-tx`).
async fn make_mvcc_table_with_gate() -> (TableManager, Arc<MvccStore>, Arc<RepoTxGate>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    let base = TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap();

    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    // Keep full history so prior versions survive vacuum.
    mvcc.set_retention(Retention::keep_history()).unwrap();

    let tbl = base
        .with_mvcc_store(Arc::clone(&mvcc))
        .with_changefeed(Arc::clone(&gate));
    (tbl, mvcc, gate)
}

async fn intern_fields(tbl: &TableManager) {
    let interner = tbl.interner().get().await.unwrap();
    let _ = interner.touch_ind("name").unwrap();
    let _ = interner.touch_ind("n").unwrap();
    tbl.interner().persist().await.unwrap();
}

fn build_record(
    name_key: &shamir_types::core::interner::InternerKey,
    n_key: &shamir_types::core::interner::InternerKey,
    name: &str,
    n: i64,
) -> InnerValue {
    let mut m = new_map();
    m.insert(name_key.clone(), InnerValue::Str(name.to_owned()));
    m.insert(n_key.clone(), InnerValue::Int(n));
    InnerValue::Map(m)
}

async fn insert_first(tbl: &TableManager, rec: &InnerValue) -> RecordId {
    tbl.insert(rec).await.unwrap()
}

async fn overwrite(mvcc: &MvccStore, id: RecordId, rec: &InnerValue) -> u64 {
    let bytes = rec.to_bytes().unwrap();
    mvcc.set_versioned(RecordKey::from_slice(id.as_bytes()), bytes)
        .await
        .unwrap()
}

fn eq_name(interner: &Interner, name: &str) -> Filter {
    Filter::Eq {
        field: field_target(interner, "name"),
        value: FilterValue::String(name.to_string()),
    }
}

fn eq_n(interner: &Interner, n: i64) -> Filter {
    Filter::Eq {
        field: field_target(interner, "n"),
        value: FilterValue::Int(n),
    }
}

fn asof_query(interner: &Interner, temporal: Temporal) -> ReadQuery {
    ReadQuery::new("t")
        .select(Select::fields([
            field_target(interner, "n"),
            field_target(interner, "name"),
        ]))
        .into_with_temporal(temporal)
}

trait IntoWithTemporal {
    fn into_with_temporal(self, temporal: Temporal) -> Self;
}

impl IntoWithTemporal for ReadQuery {
    fn into_with_temporal(mut self, temporal: Temporal) -> Self {
        self.temporal = temporal;
        self
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Test 1: AsOf(Version(v1)) returns the v1 state; Latest returns v2.
// ─────────────────────────────────────────────────────────────────────────────

/// A record inserted at v1, then updated at v2. `AsOf(Version(v1))` must
/// return the v1 value; `Latest` must return v2. If `read_as_of` is broken
/// (e.g. it reads current values instead of as-of values) the assertion on
/// `n == 1` would fail because the current value has `n = 2`.
#[tokio::test]
async fn asof_version_returns_state_at_that_version() {
    let (tbl, mvcc) = make_mvcc_table().await;
    intern_fields(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    // v1: {name: alice, n: 1}
    let id = insert_first(&tbl, &build_record(&name_key, &n_key, "alice", 1)).await;
    let v1 = mvcc.version_of(&id.to_bytes());
    // v2: {name: alice, n: 2}
    overwrite(&mvcc, id, &build_record(&name_key, &n_key, "alice", 2)).await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // AsOf(v1) → must see n = 1
    let mut q = asof_query(
        interner,
        Temporal::AsOf {
            at: At::Version(v1),
        },
    );
    q.r#where = Some(eq_name(interner, "alice"));
    let result = tbl.read(&q, &ctx).await.unwrap();
    assert_eq!(result.records.len(), 1, "AsOf(v1) returns one row");
    let n = result.records[0].get_value_i64("n").unwrap();
    assert_eq!(n, 1, "AsOf(v1) must return n=1 (the v1 value)");

    // Latest → must see n = 2
    let mut q2 = ReadQuery::new("t").select(Select::fields([field_target(interner, "n")]));
    q2.r#where = Some(eq_name(interner, "alice"));
    let res2 = tbl.read(&q2, &ctx).await.unwrap();
    assert_eq!(res2.records.len(), 1, "Latest returns one row");
    let n2 = res2.records[0].get_value_i64("n").unwrap();
    assert_eq!(n2, 2, "Latest must return n=2 (the current value)");

    // Stats tag must be temporal_asof.
    let tag = result
        .stats
        .as_ref()
        .unwrap()
        .index_used
        .as_deref()
        .unwrap_or("");
    assert!(
        tag.contains("temporal_asof"),
        "index_used must contain temporal_asof; got {:?}",
        tag
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Test 2: AsOf excludes records not yet created at that version.
// ─────────────────────────────────────────────────────────────────────────────

/// Record A is created at vA; Record B is created at vB > vA.
/// `AsOf(Version(vA))` must include A but EXCLUDE B.
/// If `read_as_of` were broken (returning current-state records) it would
/// include both A and B.
#[tokio::test]
async fn asof_excludes_records_not_yet_created() {
    let (tbl, mvcc) = make_mvcc_table().await;
    intern_fields(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    // Insert A, capture vA.
    let id_a = insert_first(&tbl, &build_record(&name_key, &n_key, "alice", 1)).await;
    let v_a = mvcc.version_of(&id_a.to_bytes());

    // Insert B (vB > vA by monotonic counter).
    let _id_b = insert_first(&tbl, &build_record(&name_key, &n_key, "bob", 2)).await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // AsOf(vA): should see A, must NOT see B.
    let q = ReadQuery::new("t")
        .select(Select::fields([
            field_target(interner, "name"),
            field_target(interner, "n"),
        ]))
        .into_with_temporal(Temporal::AsOf {
            at: At::Version(v_a),
        });
    let result = tbl.read(&q, &ctx).await.unwrap();

    assert_eq!(
        result.records.len(),
        1,
        "AsOf(vA) must return exactly 1 row (A only)"
    );
    let name = result.records[0].get_value_str("name").unwrap_or_default();
    assert_eq!(
        name, "alice",
        "AsOf(vA) must return alice, not bob (bob did not exist yet)"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Test 3: WHERE filter runs on as-of values, not current values.
// ─────────────────────────────────────────────────────────────────────────────

/// A record with n=1 at v_old is updated to n=99 at v_new.
/// `WHERE n == 1` under `AsOf(Version(v_old))` MUST match.
/// `WHERE n == 1` under `Latest` MUST NOT match.
///
/// If `read_as_of` runs the WHERE on current values (n=99) the AsOf query
/// would return 0 rows; the test catches this.
#[tokio::test]
async fn asof_where_filter_on_as_of_value() {
    let (tbl, mvcc) = make_mvcc_table().await;
    intern_fields(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    // v_old: {name: alice, n: 1}
    let id = insert_first(&tbl, &build_record(&name_key, &n_key, "alice", 1)).await;
    let v_old = mvcc.version_of(&id.to_bytes());

    // v_new: {name: alice, n: 99}
    overwrite(&mvcc, id, &build_record(&name_key, &n_key, "alice", 99)).await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // AsOf(v_old) WHERE n == 1 → must return 1 row (n was 1 then).
    let mut q_asof = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "n")]))
        .into_with_temporal(Temporal::AsOf {
            at: At::Version(v_old),
        });
    q_asof.r#where = Some(eq_n(interner, 1));
    let res_asof = tbl.read(&q_asof, &ctx).await.unwrap();
    assert_eq!(
        res_asof.records.len(),
        1,
        "AsOf(v_old) WHERE n==1 must match (n was 1 at that version)"
    );

    // Latest WHERE n == 1 → must return 0 rows (n is now 99).
    let mut q_latest = ReadQuery::new("t").select(Select::fields([field_target(interner, "n")]));
    q_latest.r#where = Some(eq_n(interner, 1));
    let res_latest = tbl.read(&q_latest, &ctx).await.unwrap();
    assert_eq!(
        res_latest.records.len(),
        0,
        "Latest WHERE n==1 must not match (current n=99)"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Test 4: AsOf(Timestamp) resolves to a version or returns a clear error.
// ─────────────────────────────────────────────────────────────────────────────

/// `AsOf(Timestamp(t))` resolves to the correct version when a committed
/// version has a recorded ts ≤ t.  It must NOT silently fall back to Latest.
///
/// We use the MvccStore clock: write a record, then query with a timestamp
/// larger than "now" — this should resolve to the written version. If there
/// is no recorded ts (or the timestamp is before any version) we expect a
/// clear validation error.
///
/// Two sub-cases:
/// a) timestamp ≥ the first commit's recorded ts → resolves, returns n=1.
/// b) timestamp = 0 (before any commit) → clear error (no version ≤ ts=0).
#[tokio::test]
async fn asof_timestamp_resolves_or_errors() {
    let (tbl, mvcc) = make_mvcc_table().await;
    intern_fields(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    // Write a record so at least one ts-key exists.
    let id = insert_first(&tbl, &build_record(&name_key, &n_key, "alice", 1)).await;
    let _ = id;

    // Sub-case b: ts = 0 — no version can have ts ≤ 0 (real timestamps are
    // millis since UNIX_EPOCH, so >> 0).
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let q_ts0 = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "n")]))
        .into_with_temporal(Temporal::AsOf {
            at: At::Timestamp(0),
        });
    let err = tbl.read(&q_ts0, &ctx).await.unwrap_err();
    match err {
        DbError::Validation(msg) => {
            assert!(
                msg.contains("AsOf(Timestamp("),
                "error must mention AsOf(Timestamp(; got {:?}",
                msg
            );
            assert!(
                !msg.to_lowercase().contains("not yet supported"),
                "must NOT say 'not yet supported'; got {:?}",
                msg
            );
        }
        other => panic!("expected DbError::Validation, got {:?}", other),
    }

    // Sub-case a: ts = u64::MAX — resolves to the most recent version.
    // A timestamp larger than any real clock value always resolves to the
    // last committed version; we just verify the query succeeds and returns
    // alice (the only record).
    let q_big = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "name")]))
        .into_with_temporal(Temporal::AsOf {
            at: At::Timestamp(u64::MAX),
        });
    let res = tbl.read(&q_big, &ctx).await.unwrap();
    assert_eq!(
        res.records.len(),
        1,
        "AsOf(Timestamp(MAX)) must resolve and return the record"
    );
    let name = res.records[0].get_value_str("name").unwrap_or_default();
    assert_eq!(name, "alice");

    let _ = mvcc;
}

// ─────────────────────────────────────────────────────────────────────────────
// CR-B1 (#767): a concurrent DELETE must not make a row vanish from
// `read_as_of` at a pinned version that precedes the delete.
// ─────────────────────────────────────────────────────────────────────────────

/// A row alive at a pinned snapshot version is then DELETEd by a separate
/// write. `read_as_of` at the pinned (pre-delete) version must still return
/// the row — `current_stream`'s enumeration suppresses tombstoned keys
/// entirely (the CURRENT winner is empty), so before the fix `read_as_of`
/// never even attempts a `get_at` call for this id and silently drops it.
#[tokio::test]
async fn asof_still_sees_row_deleted_after_the_pinned_version() {
    let (tbl, mvcc, gate) = make_mvcc_table_with_gate().await;
    intern_fields(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    // v1: {name: alice, n: 1} — pin a snapshot at this version.
    let id = insert_first(&tbl, &build_record(&name_key, &n_key, "alice", 1)).await;
    let v1 = mvcc.version_of(&id.to_bytes());

    // A live snapshot pin, mirroring a cursor's `gate.open_snapshot()` — this
    // guarantees the MVCC GC floor cannot advance past v1 while it's held.
    let _snapshot = gate.open_snapshot().await;

    // Concurrent DELETE — a separate write path removes the row entirely.
    mvcc.delete_versioned(RecordKey::from_slice(id.as_bytes()))
        .await
        .unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // AsOf(v1) must still see the pre-delete value — the row was alive then.
    let q = ReadQuery::new("t")
        .select(Select::fields([
            field_target(interner, "n"),
            field_target(interner, "name"),
        ]))
        .into_with_temporal(Temporal::AsOf {
            at: At::Version(v1),
        });
    let result = tbl.read(&q, &ctx).await.unwrap();
    assert_eq!(
        result.records.len(),
        1,
        "AsOf(v1) must still return the row deleted AFTER v1 (bug: current_stream's \
         tombstone-suppression drops it from enumeration entirely)"
    );
    let n = result.records[0].get_value_i64("n").unwrap();
    assert_eq!(n, 1, "AsOf(v1) must return the pre-delete value n=1");

    // Sanity: Latest must NOT see the now-deleted row.
    let q_latest = ReadQuery::new("t").select(Select::fields([field_target(interner, "n")]));
    let res_latest = tbl.read(&q_latest, &ctx).await.unwrap();
    assert_eq!(
        res_latest.records.len(),
        0,
        "Latest must not see the deleted row"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Test 5: Latest and History paths are unchanged.
// ─────────────────────────────────────────────────────────────────────────────

/// Regression guard: after introducing `read_as_of`, both the default
/// `Latest` path and the `History` path must continue to work exactly as
/// before. A Latest query returns only the current value (no temporal meta);
/// a History query returns the full version timeline.
#[tokio::test]
async fn latest_and_history_unchanged() {
    let (tbl, mvcc) = make_mvcc_table().await;
    intern_fields(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    let id = insert_first(&tbl, &build_record(&name_key, &n_key, "alice", 1)).await;
    overwrite(&mvcc, id, &build_record(&name_key, &n_key, "alice", 2)).await;
    overwrite(&mvcc, id, &build_record(&name_key, &n_key, "alice", 3)).await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // ── Latest ───────────────────────────────────────────────────────────────
    let q_latest = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "n")]))
        .filter(Filter::Eq {
            field: field_target(interner, "name"),
            value: FilterValue::String("alice".to_string()),
        });
    let res_latest = tbl.read(&q_latest, &ctx).await.unwrap();
    assert_eq!(res_latest.records.len(), 1, "Latest returns one row");
    let n = res_latest.records[0].get_value_i64("n").unwrap();
    assert_eq!(n, 3, "Latest must return current value n=3");
    assert!(
        res_latest.records[0].get_value_owned("_version").is_none(),
        "Latest must not attach _version"
    );

    // ── History ──────────────────────────────────────────────────────────────
    let mut q_hist = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "n")]))
        .filter(Filter::Eq {
            field: field_target(interner, "name"),
            value: FilterValue::String("alice".to_string()),
        });
    q_hist.temporal = Temporal::History {
        from: None,
        to: None,
        limit: None,
        order: shamir_query_types::read::OrderDirection::Asc,
    };
    let res_hist = tbl.read(&q_hist, &ctx).await.unwrap();
    assert_eq!(
        res_hist.records.len(),
        3,
        "History must return all 3 versions"
    );
    let versions: Vec<u64> = res_hist
        .records
        .iter()
        .filter_map(|r| r.get_value_u64("_version"))
        .collect();
    assert_eq!(versions, vec![1, 2, 3], "History versions ascending 1,2,3");

    let hist_tag = res_hist
        .stats
        .as_ref()
        .unwrap()
        .index_used
        .as_deref()
        .unwrap_or("");
    assert!(
        hist_tag.contains("temporal_history"),
        "History must report temporal_history; got {:?}",
        hist_tag
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Numeric AsOf record-id alignment
// ─────────────────────────────────────────────────────────────────────────────

async fn seed_alice_asof_rows(
    tbl: &TableManager,
    mvcc: &MvccStore,
) -> (u64, TFxMap<i64, RecordId>) {
    intern_fields(tbl).await;
    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    let mut ids = Vec::new();
    let mut n_to_id = TFxMap::default();
    for n in [1_i64, 2, 3] {
        let id = insert_first(tbl, &build_record(&name_key, &n_key, "alice", n)).await;
        ids.push(id);
        n_to_id.insert(n, id);
    }
    let pinned = ids
        .iter()
        .map(|id| mvcc.version_of(&id.to_bytes()))
        .max()
        .unwrap();
    (pinned, n_to_id)
}

fn asof_projection_pair(row: &QueryRecord) -> (i64, Option<RecordId>) {
    match row {
        QueryRecord::Projection(slots, id) => {
            let n = match slots.get(&OutputSlot(0)) {
                Some(DVal::Int(value)) => *value,
                other => panic!("expected slot 0 Int, got {other:?}"),
            };
            (n, *id)
        }
        other => panic!("expected numeric Projection row, got {other:?}"),
    }
}

#[tokio::test]
async fn numeric_asof_topk_rows_carry_aligned_ids() {
    let (tbl, mvcc) = make_mvcc_table().await;
    let (pinned, n_to_id) = seed_alice_asof_rows(&tbl, &mvcc).await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let mut q = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "n")]))
        .filter(eq_name(interner, "alice"))
        .order_by(OrderBy::asc(field_target(interner, "n")))
        .limit(2);
    q.temporal = Temporal::AsOf {
        at: At::Version(pinned),
    };
    let result = tbl
        .read_with_encoding(&q, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    assert_eq!(
        result.records.len(),
        2,
        "AsOf top-K limit 2 returns two rows"
    );
    let got: Vec<(i64, Option<RecordId>)> =
        result.records.iter().map(asof_projection_pair).collect();
    assert_eq!(
        got,
        vec![(1, Some(n_to_id[&1])), (2, Some(n_to_id[&2]))],
        "AsOf top-K rows must carry aligned record ids"
    );
}

#[tokio::test]
async fn numeric_asof_full_scan_rows_carry_aligned_ids() {
    let (tbl, mvcc) = make_mvcc_table().await;
    let (pinned, n_to_id) = seed_alice_asof_rows(&tbl, &mvcc).await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // Sanity: the filter matches all three records at the pinned snapshot.
    let mut baseline = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "n")]))
        .filter(eq_name(interner, "alice"));
    baseline.temporal = Temporal::AsOf {
        at: At::Version(pinned),
    };
    let baseline_result = tbl
        .read_with_encoding(&baseline, &ctx, ResultEncoding::Id)
        .await
        .unwrap();
    assert_eq!(
        baseline_result.records.len(),
        3,
        "filter must match all three AsOf records"
    );

    // DESC + OFFSET with no finite limit takes the full-scan tail.
    let mut q = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "n")]))
        .filter(eq_name(interner, "alice"))
        .order_by(OrderBy::desc(field_target(interner, "n")))
        .pagination(Pagination::LimitOffset {
            limit: None,
            offset: 1,
        });
    q.temporal = Temporal::AsOf {
        at: At::Version(pinned),
    };
    let result = tbl
        .read_with_encoding(&q, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    assert_eq!(
        result.records.len(),
        2,
        "OFFSET 1 with no limit keeps the two rows after n=3"
    );
    let got: Vec<(i64, Option<RecordId>)> =
        result.records.iter().map(asof_projection_pair).collect();
    assert_eq!(
        got,
        vec![(2, Some(n_to_id[&2])), (1, Some(n_to_id[&1]))],
        "AsOf full-scan rows must carry aligned record ids"
    );
}

#[tokio::test]
async fn asof_keyset_without_a_sorted_index_follows_the_key() {
    let (tbl, mvcc) = make_mvcc_table().await;
    intern_fields(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    let mut version = 0;
    for n in 1..=5 {
        let id = insert_first(&tbl, &build_record(&name_key, &n_key, "row", n)).await;
        version = mvcc.version_of(&id.to_bytes());
    }

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    for (order, key, want) in [
        (OrderBy::asc(field_target(interner, "n")), 2, [3, 4]),
        (OrderBy::desc(field_target(interner, "n")), 4, [3, 2]),
    ] {
        let mut q = ReadQuery::new("t")
            .select(Select::fields([field_target(interner, "n")]))
            .order_by(order)
            .pagination(Pagination::after(vec![DVal::Int(key)], Some(2)));
        q.temporal = Temporal::AsOf {
            at: At::Version(version),
        };
        let result = tbl.read(&q, &ctx).await.unwrap();
        let got: Vec<i64> = result
            .records
            .iter()
            .map(|row| row.get_value_owned("n").unwrap().as_i64().unwrap())
            .collect();
        assert_eq!(got, want);
    }
}

#[tokio::test]
async fn asof_keyset_after_with_where_is_refused() {
    let (tbl, mvcc) = make_mvcc_table().await;
    intern_fields(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let name_key = interner.touch_ind("name").unwrap().into_key();
    let n_key = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    let id = insert_first(&tbl, &build_record(&name_key, &n_key, "alice", 1)).await;
    let version = mvcc.version_of(&id.to_bytes());

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let mut q = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "n")]))
        .filter(eq_name(interner, "alice"))
        .order_by(OrderBy::asc(field_target(interner, "n")))
        .pagination(Pagination::after(vec![DVal::Int(0)], Some(2)));
    q.temporal = Temporal::AsOf {
        at: At::Version(version),
    };

    let err = tbl.read(&q, &ctx).await.unwrap_err();
    match err {
        DbError::Validation(msg) => assert!(
            msg.contains("Pagination::After"),
            "expected refusal naming Pagination::After, got {msg:?}"
        ),
        other => panic!("expected DbError::Validation, got {other:?}"),
    }
}
