//! S-write server capability tests — id-keyed msgpack insert path.
//!
//! Exercises the `records_idmsgpack` branch of `execute_insert_tx`:
//!
//! 1. **Byte-identity convergence**: id-keyed and name-keyed inserts of the
//!    same logical record produce byte-identical stored bytes, and the records
//!    de-intern to identical QueryValues.
//! 2. **Indexed insert via records_idmsgpack**: an indexed field inserted via
//!    the id-keyed path is indexed correctly (lookup finds the record).
//! 3. **Security — unresolved key rejected**: bytes with a key id outside the
//!    interner's range are rejected; no record is staged or written.
//! 4. **Validator on id-keyed**: a bound Insert validator runs on id-keyed
//!    records; a violating record is rejected by `run_validators_qv`.
//! 5. **Reserved filter-marker keys (#2128)**: `$ref`/`$query`/`$fn`/`$expr`/
//!    `$cond`/`$param` as record keys (top-level, nested maps, maps in
//!    arrays) are rejected with `DbError::Validation`; ordinary `$`-containing
//!    keys are accepted.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use serde_bytes::ByteBuf;
use smallvec::smallvec;

use crate::table::tests::write::support::dict_scope;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_types::read::FieldId;
use shamir_query_types::write::InsertOp;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::codecs::interned::{query_value_to_storage_bytes, record_view_to_query_value};
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::RecordView;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::db_instance::db_instance::DbInstance;
use crate::query::filter::eval_context::FilterContext;
use crate::query::read::ReadQuery;
use crate::repo::RepoConfig;
use crate::table::record_cow::RecordCow;
use crate::table::tests::write::record_mutation::execution::shared::write_exec_tests::{
    insert_via_tx, setup_empty_table,
};
use crate::table::TableConfig;
use crate::table::TableManager;
use crate::validator::{
    RecordFields, RecordValidator, Validation, ValidatorBinding, ValidatorCtx, ValidatorRegistry,
    WriteOp,
};
use shamir_engine_repo::repo_types::BoxRepoFactory;
use shamir_types::access::Actor;
use shamir_types::mpack;
use shamir_types::record_view::ScalarRef;

// ============================================================================
// Stub validators
// ============================================================================

/// A validator that rejects records whose "score" field is negative.
///
/// Reads `score` via `new.scalar(&[score_id])` using the compiled field-id
/// interface (§C wire `FieldId`).
struct RejectNegativeScore(FieldId);

#[async_trait]
impl RecordValidator for RejectNegativeScore {
    async fn validate(
        &self,
        new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        let score = new.and_then(|f| f.scalar(&[self.0])).and_then(|s| {
            if let ScalarRef::Int(i) = s {
                Some(i)
            } else {
                None
            }
        });
        if matches!(score, Some(n) if n < 0) {
            Validation::reject()
        } else {
            Validation::accept()
        }
    }
}

// ============================================================================
// Helpers
// ============================================================================

/// Create a bare `TableManager` backed by two in-memory stores.
async fn make_table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    TableManager::create("t".into(), data, info).await.unwrap()
}

/// Build an `InsertOp` with only `records_idmsgpack` populated (no `values`).
/// The builder transports the bytes but cannot encode these ID-keyed records;
/// the exact pre-encoded bytes are crafted in the test helper.
fn idmsgpack_op(table: &str, bufs: Vec<ByteBuf>) -> InsertOp {
    let mut b = write::insert(table);
    for buf in bufs {
        b = b.row_idmsgpack(buf);
    }
    b.build(&LocalFieldDictionary::new())
        .expect("idmsgpack rows bypass the dictionary scope")
}

/// Run `execute_insert_tx` directly without commit (staging only).
/// Used by tests that only need the `execute_insert_tx` return value
/// (security rejection, validator rejection) — no committed data is needed.
async fn stage_insert(
    tbl: &TableManager,
    op: &InsertOp,
) -> Result<crate::query::write::WriteResult, shamir_storage::error::DbError> {
    let mut tx = TxContext::new(TxId::new(99), 0, u64::MAX, IsolationLevel::Snapshot);
    tx.implicit = true;
    tbl.execute_insert_tx(
        op,
        &mut tx,
        true,
        None,
        &shamir_types::access::Actor::System,
        0,
    )
    .await
}

/// Collect all (RecordId, raw_bytes) pairs from the committed table store.
async fn collect_all_raw(tbl: &TableManager) -> Vec<(RecordId, bytes::Bytes)> {
    let stream = tbl.list_stream(100);
    futures::pin_mut!(stream);
    let mut out = Vec::new();
    while let Some(batch) = stream.next().await {
        for (rid, cow) in batch.unwrap() {
            let raw = match cow {
                RecordCow::Borrowed(b) => b,
                RecordCow::Owned(iv) => iv.to_bytes().unwrap(),
            };
            out.push((rid, raw));
        }
    }
    out
}

// ============================================================================
// Test 1 — Byte-identity convergence: id-keyed ≡ name-keyed
// ============================================================================

/// The KEY convergence test.
///
/// Take a logical record `{ "name": "Alice", "age": 30 }` and insert it via:
///   - Path A: `values` (name-keyed QueryValue — server interns and encodes).
///   - Path B: `records_idmsgpack` (pre-encoded id-keyed bytes using the same
///     interner, mimicking a client that has already interned all field names).
///
/// Both paths must produce the SAME stored bytes (byte-identical after commit).
/// The records must also de-intern to identical QueryValues.
#[tokio::test]
async fn idmsgpack_byte_identity_convergence() {
    let (table, repo) = setup_empty_table().await;
    let interner = table.interner().get().await.unwrap();

    // Persist the interner so path A and path B share a stable id namespace.
    // The dictionary scope for path A touches "name" and "age" (idempotent);
    // path B's intern_fn below returns the same ids.
    table.interner().persist().await.unwrap();

    // ── Path A: name-keyed via `values` ──────────────────────────────────
    let op_a = write::insert("users")
        .row(
            doc()
                .set("name", "Alice")
                .unwrap()
                .set("age", 30_i64)
                .unwrap(),
        )
        .build(dict_scope(&table, &["name", "age"]).await.as_ref())
        .unwrap();
    let res_a = insert_via_tx(&repo, &table, &op_a, true).await.unwrap();
    assert_eq!(res_a.affected, 1, "path-A must insert 1 record");

    let id_a_str = res_a.records[0]
        .get_value_owned("_id")
        .and_then(|v| v.as_str().map(str::to_owned))
        .expect("path-A: _id must be present in result");
    let id_a: RecordId = id_a_str.parse().expect("_id must be a valid RecordId");

    // ── Path B: id-keyed via `records_idmsgpack` ─────────────────────────
    // Pre-encode the same logical record using `query_value_to_storage_bytes`
    // and the server interner — the canonical client-side pre-encoding path.
    // This produces byte-identical output to what the server's `values` path
    // would produce (same codec, same interned key ids, same field order).
    let record_qv = mpack!({ "name": "Alice", "age": 30 });
    let intern_fn = |key: &str| -> Result<InternerKey, shamir_types::codecs::CodecError> {
        interner
            .touch_ind(key)
            .map(|ti| ti.into_key())
            .map_err(|e| {
                shamir_types::codecs::CodecError::Decode(format!("intern '{}': {}", key, e))
            })
    };
    let pre_encoded = query_value_to_storage_bytes(&record_qv, &intern_fn).unwrap();

    let op_b = idmsgpack_op("users", vec![ByteBuf::from(pre_encoded.to_vec())]);
    let table_b = table.clone();
    let res_b = repo
        .run_implicit_batch_tx(Actor::System, "idmsgpack_convergence_B", move |tx| {
            Box::pin(async move {
                table_b
                    .execute_insert_tx(
                        &op_b,
                        tx,
                        true,
                        None,
                        &shamir_types::access::Actor::System,
                        0,
                    )
                    .await
            })
        })
        .await
        .unwrap();
    assert_eq!(res_b.affected, 1, "path-B must insert 1 record");

    // Both records committed — table must have 2.
    assert_eq!(table.count().await.unwrap(), 2, "table must have 2 records");

    // ── Stored bytes comparison ───────────────────────────────────────────
    let all_raw = collect_all_raw(&table).await;
    assert_eq!(all_raw.len(), 2, "store must have 2 entries");

    let bytes_a = all_raw
        .iter()
        .find(|(id, _)| *id == id_a)
        .map(|(_, b)| b.clone())
        .expect("path-A record must be present in the store");
    let bytes_b = all_raw
        .iter()
        .find(|(id, _)| *id != id_a)
        .map(|(_, b)| b.clone())
        .expect("path-B record must be present in the store");

    assert_eq!(
        bytes_a.as_ref(),
        bytes_b.as_ref(),
        "stored bytes must be byte-identical:\n  path-A: {bytes_a:?}\n  path-B: {bytes_b:?}"
    );

    // ── Read-back / de-intern comparison ─────────────────────────────────
    let view_a = RecordView::new(&bytes_a).unwrap();
    let view_b = RecordView::new(&bytes_b).unwrap();
    let qv_a = record_view_to_query_value(&view_a, interner).unwrap();
    let qv_b = record_view_to_query_value(&view_b, interner).unwrap();
    assert_eq!(
        qv_a, qv_b,
        "de-interned QueryValues must match:\n  path-A: {qv_a:?}\n  path-B: {qv_b:?}"
    );
}

// ============================================================================
// Test 2 — Indexed insert via records_idmsgpack
// ============================================================================

/// An indexed field inserted via `records_idmsgpack` must be posted to the
/// index so that a subsequent equality lookup finds the record.
#[tokio::test]
async fn idmsgpack_indexed_insert() {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let table = db.get_table("default", "users").await.unwrap();
    let repo = db.get_repo("default").unwrap();

    // Intern field names so we can pre-encode with the server's key ids.
    let interner = table.interner().get().await.unwrap();
    let name_k = interner.touch_ind("name").unwrap().into_key();
    let status_k = interner.touch_ind("status").unwrap().into_key();
    table.interner().persist().await.unwrap();

    // Create an index on "status".
    table.create_index("status_idx", &["status"]).await.unwrap();

    // Pre-encode { name: "Alice", status: "active" } id-keyed.
    let mut m = new_map();
    m.insert(name_k, InnerValue::Str("Alice".into()));
    m.insert(status_k, InnerValue::Str("active".into()));
    let bytes = InnerValue::Map(m).to_bytes().unwrap();

    // Insert via records_idmsgpack through the production implicit-tx path.
    let op = idmsgpack_op("users", vec![ByteBuf::from(bytes.to_vec())]);
    let result = repo
        .run_implicit_batch_tx(Actor::System, "test_idmsgpack_indexed", move |tx| {
            let owned_table = table.clone();
            let owned_op = op.clone();
            Box::pin(async move {
                owned_table
                    .execute_insert_tx(
                        &owned_op,
                        tx,
                        true,
                        None,
                        &shamir_types::access::Actor::System,
                        0,
                    )
                    .await
            })
        })
        .await
        .unwrap();
    assert_eq!(result.affected, 1);

    // Query via the index: WHERE status = "active" must find Alice.
    let table2 = db.get_table("default", "users").await.unwrap();
    assert_eq!(table2.count().await.unwrap(), 1);

    let interner2 = table2.interner().get().await.unwrap();
    let refs = shamir_types::types::common::new_map();
    let ctx = FilterContext::new(interner2, &refs);
    let scope2 = dict_scope(&table2, &["status"]).await;
    let query =
        ReadQuery::new("users").filter(filter::eq(scope2.as_ref(), "status", "active").unwrap());
    let read_result = table2.read(&query, &ctx).await.unwrap();

    assert_eq!(
        read_result.records.len(),
        1,
        "index lookup must return exactly 1 record"
    );
    assert_eq!(
        read_result
            .stats
            .as_ref()
            .and_then(|s| s.index_used.as_deref()),
        Some("status_idx"),
        "query must be served via the index"
    );
}

// ============================================================================
// Test 3 — Security: unresolved key rejected, nothing staged
// ============================================================================

/// Bytes containing a key id that does NOT exist in the server's interner
/// must be rejected BEFORE staging by `validate_keys_resolve_interner`.
///
/// The whole INSERT must return `Err` and leave no record in the staging
/// write-set.
#[tokio::test]
async fn idmsgpack_security_unresolved_key_rejected() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();

    // Intern two real keys so the interner is non-empty.
    let _ = interner.touch_ind("real_field_a").unwrap().into_key();
    let _ = interner.touch_ind("real_field_b").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    // Forge a record with key id = 9999 — no such id in the interner.
    let forged_key = InternerKey::new(9999);
    let mut m = new_map();
    m.insert(forged_key, InnerValue::Int(42));
    let forged_bytes = InnerValue::Map(m).to_bytes().unwrap();

    let op = idmsgpack_op("t", vec![ByteBuf::from(forged_bytes.to_vec())]);
    let err = stage_insert(&tbl, &op).await;

    assert!(
        err.is_err(),
        "insert with unresolved key id=9999 must return Err, got: Ok"
    );
}

// ============================================================================
// Test 4 — Validator on id-keyed insert
// ============================================================================

/// A bound Insert validator runs on id-keyed records.
///
/// - `{ name: "Alice", score: 10 }` — valid (score ≥ 0) → `execute_insert_tx` returns `Ok`.
/// - `{ name: "Bob",   score: -5 }` — invalid (score < 0) → returns `Err`.
///
/// No commit is needed: the `execute_insert_tx` return value is authoritative.
/// Rejection happens BEFORE `insert_tx_many_bytes` so the staging is aborted.
#[tokio::test]
async fn idmsgpack_validator_rejects_violating_record() {
    let mut tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();

    // Intern field names FIRST: the validator probes `score` by its compiled
    // wire `FieldId` (§C), which must be the id this table's interner assigns
    // — the same ids the id-keyed bytes below are pre-encoded with.
    let name_k = interner.touch_ind("name").unwrap().into_key();
    let score_k = interner.touch_ind("score").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    let score_id = FieldId::new(score_k.id()).unwrap();

    let val_id = RecordId::system("reject_negative_score");
    let reg = Arc::new(ValidatorRegistry::new());
    reg.register(
        val_id,
        "reject_negative_score",
        Arc::new(RejectNegativeScore(score_id)) as Arc<dyn RecordValidator>,
    )
    .unwrap();

    let bindings = [ValidatorBinding {
        validator_id: val_id,
        ops: smallvec![WriteOp::Insert],
        priority: 1000,
    }];
    tbl.set_validator_registry(Arc::clone(&reg));
    tbl.add_validator_binding(bindings[0].clone())
        .await
        .unwrap();

    // ── Valid record (score = 10): must be accepted ───────────────────────
    let mut m_ok = new_map();
    m_ok.insert(name_k.clone(), InnerValue::Str("Alice".into()));
    m_ok.insert(score_k.clone(), InnerValue::Int(10));
    let bytes_ok = InnerValue::Map(m_ok).to_bytes().unwrap();

    let op_ok = idmsgpack_op("t", vec![ByteBuf::from(bytes_ok.to_vec())]);
    let res_ok = stage_insert(&tbl, &op_ok).await;
    assert!(
        res_ok.is_ok(),
        "valid record (score=10) must be accepted by the validator, got: {res_ok:?}"
    );

    // ── Invalid record (score = -5): must be rejected ─────────────────────
    let mut m_bad = new_map();
    m_bad.insert(name_k, InnerValue::Str("Bob".into()));
    m_bad.insert(score_k, InnerValue::Int(-5));
    let bytes_bad = InnerValue::Map(m_bad).to_bytes().unwrap();

    let op_bad = idmsgpack_op("t", vec![ByteBuf::from(bytes_bad.to_vec())]);
    let res_bad = stage_insert(&tbl, &op_bad).await;
    assert!(
        res_bad.is_err(),
        "record with score=-5 must be rejected by the validator, got: Ok"
    );
}

// ============================================================================
// Test 5 — return_result: id-keyed records appear in RETURNING rows
// ============================================================================

/// INSERT via `records_idmsgpack` with `return_result=true` must return
/// `records.len() == affected` and each returned row must carry the correct
/// name-keyed fields (de-interned from the id-keyed bytes).
///
/// This is the regression test for the bug where `build_insert_result_records`
/// only produced rows for the `values` branch, silently dropping id-keyed
/// rows from the RETURNING list.
#[tokio::test]
async fn idmsgpack_return_result_records_match_affected() {
    let (table, repo) = setup_empty_table().await;
    let interner = table.interner().get().await.unwrap();

    // Pre-encode two records id-keyed, simulating a v2 pass-through client.
    let intern_fn = |key: &str| -> Result<InternerKey, shamir_types::codecs::CodecError> {
        interner
            .touch_ind(key)
            .map(|ti| ti.into_key())
            .map_err(|e| {
                shamir_types::codecs::CodecError::Decode(format!("intern '{}': {}", key, e))
            })
    };

    let rec_a = mpack!({
        "name": "Alice",
        "age": 30
    });
    let rec_b = mpack!({
        "name": "Bob",
        "age": 25
    });

    let bytes_a = query_value_to_storage_bytes(&rec_a, &intern_fn).unwrap();
    let bytes_b = query_value_to_storage_bytes(&rec_b, &intern_fn).unwrap();

    let op = idmsgpack_op(
        "users",
        vec![
            ByteBuf::from(bytes_a.to_vec()),
            ByteBuf::from(bytes_b.to_vec()),
        ],
    );

    let table_c = table.clone();
    let result = repo
        .run_implicit_batch_tx(Actor::System, "idmsgpack_returning", move |tx| {
            Box::pin(async move {
                table_c
                    .execute_insert_tx(&op, tx, true, None, &shamir_types::access::Actor::System, 0)
                    .await
            })
        })
        .await
        .unwrap();

    // Core invariant: records.len() == affected.
    assert_eq!(result.affected, 2);
    assert_eq!(
        result.records.len(),
        result.affected as usize,
        "records.len() must equal affected — every inserted record \
         gets a RETURNING row"
    );

    // Each returned row must carry an `_id` and the correct field names.
    for (i, rec) in result.records.iter().enumerate() {
        assert!(
            rec.get_value_owned("_id").is_some(),
            "record[{i}] must have _id in RETURNING row"
        );
        assert!(
            rec.get_value_owned("name").is_some(),
            "record[{i}] must have 'name' (de-interned) in RETURNING row"
        );
        assert!(
            rec.get_value_owned("age").is_some(),
            "record[{i}] must have 'age' (de-interned) in RETURNING row"
        );
    }

    // Verify field values match what was inserted.
    assert_eq!(
        result.records[0].get_value_owned("name"),
        Some(shamir_types::types::value::QueryValue::Str(
            "Alice".to_string()
        ))
    );
    assert_eq!(
        result.records[0].get_value_owned("age"),
        Some(shamir_types::types::value::QueryValue::Int(30))
    );
    assert_eq!(
        result.records[1].get_value_owned("name"),
        Some(shamir_types::types::value::QueryValue::Str(
            "Bob".to_string()
        ))
    );
    assert_eq!(
        result.records[1].get_value_owned("age"),
        Some(shamir_types::types::value::QueryValue::Int(25))
    );
}

/// Mixed INSERT: both `values` and `records_idmsgpack` populated,
/// `return_result=true`. The combined RETURNING list must have
/// `records.len() == affected` with values-branch rows first, then
/// id-keyed rows.
#[tokio::test]
async fn mixed_values_and_idmsgpack_return_result() {
    let (table, repo) = setup_empty_table().await;
    let interner = table.interner().get().await.unwrap();

    // Pre-encode one id-keyed record.
    let intern_fn = |key: &str| -> Result<InternerKey, shamir_types::codecs::CodecError> {
        interner
            .touch_ind(key)
            .map(|ti| ti.into_key())
            .map_err(|e| {
                shamir_types::codecs::CodecError::Decode(format!("intern '{}': {}", key, e))
            })
    };

    let rec_id = mpack!({
        "name": "Bob",
        "age": 25
    });
    let bytes_id = query_value_to_storage_bytes(&rec_id, &intern_fn).unwrap();

    // Build an InsertOp with BOTH branches populated.
    let op = write::insert("users")
        .row(
            doc()
                .set("name", "Alice")
                .unwrap()
                .set("age", 30_i64)
                .unwrap(),
        )
        .row_idmsgpack(ByteBuf::from(bytes_id.to_vec()))
        .build(dict_scope(&table, &["name", "age"]).await.as_ref())
        .unwrap();

    let table_c = table.clone();
    let result = repo
        .run_implicit_batch_tx(Actor::System, "mixed_returning", move |tx| {
            Box::pin(async move {
                table_c
                    .execute_insert_tx(&op, tx, true, None, &shamir_types::access::Actor::System, 0)
                    .await
            })
        })
        .await
        .unwrap();

    assert_eq!(result.affected, 2);
    assert_eq!(
        result.records.len(),
        result.affected as usize,
        "mixed insert: records.len() must equal affected"
    );

    // Values-branch row first, then id-keyed row.
    assert_eq!(
        result.records[0].get_value_owned("name"),
        Some(shamir_types::types::value::QueryValue::Str(
            "Alice".to_string()
        ))
    );
    assert_eq!(
        result.records[1].get_value_owned("name"),
        Some(shamir_types::types::value::QueryValue::Str(
            "Bob".to_string()
        ))
    );
}

// ============================================================================
// Test 5 — #2128: reserved filter-marker keys rejected on the id-keyed path
// ============================================================================

/// Build id-keyed record bytes from `(key, InnerValue)` entries.
fn record_bytes(entries: Vec<(InternerKey, InnerValue)>) -> Vec<u8> {
    let mut m = new_map();
    for (k, v) in entries {
        m.insert(k, v);
    }
    InnerValue::Map(m).to_bytes().unwrap().to_vec()
}

/// Assert that staging `bufs` as id-keyed records fails with an error whose
/// text names the reserved `marker` and the expected zero-based record index
/// (`record N`) — without requiring a particular error variant or wire code.
async fn assert_marker_rejected(
    tbl: &TableManager,
    marker: &str,
    expected_index: usize,
    bufs: Vec<Vec<u8>>,
) {
    let op = idmsgpack_op("t", bufs.into_iter().map(ByteBuf::from).collect());
    let err = stage_insert(tbl, &op)
        .await
        .expect_err("reserved marker key must be rejected");
    let msg = format!("{err}");
    assert!(
        msg.contains(marker),
        "error text must name reserved marker '{marker}': {msg}"
    );
    assert!(
        msg.contains(&format!("record {expected_index}")),
        "error text must carry the expected zero-based record index \
         {expected_index}: {msg}"
    );
}

/// Every reserved filter marker (spellings from the name-keyed FilterValue
/// decoder: `$ref` / `$query` / `$fn` / `$expr` / `$cond` / `$param`) must be
/// rejected when used as a TOP-LEVEL record key on the id-keyed path.
#[tokio::test]
async fn idmsgpack_reserved_markers_top_level_rejected() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();
    for marker in ["$ref", "$query", "$fn", "$expr", "$cond", "$param"] {
        let mk = interner.touch_ind(marker).unwrap().into_key();
        let bytes = record_bytes(vec![(mk, InnerValue::Int(1))]);
        assert_marker_rejected(&tbl, marker, 0, vec![bytes]).await;
    }
}

/// A reserved marker nested TWO map levels deep must also be rejected.
#[tokio::test]
async fn idmsgpack_reserved_marker_nested_two_levels_rejected() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();
    let outer = interner.touch_ind("outer").unwrap().into_key();
    let mid = interner.touch_ind("inner").unwrap().into_key();
    let cond = interner.touch_ind("$cond").unwrap().into_key();
    let marker_map = InnerValue::Map({
        let mut m = new_map();
        m.insert(cond, InnerValue::Int(1));
        m
    });
    let inner = InnerValue::Map({
        let mut m = new_map();
        m.insert(mid, marker_map);
        m
    });
    let bytes = record_bytes(vec![(outer, inner)]);
    assert_marker_rejected(&tbl, "$cond", 0, vec![bytes]).await;
}

/// A map carrying a reserved marker key inside an array — and inside an
/// ARRAY OF ARRAYS — must be rejected by the recursive walk.
#[tokio::test]
async fn idmsgpack_reserved_marker_map_in_array_rejected() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();
    let data = interner.touch_ind("data").unwrap().into_key();
    let param = interner.touch_ind("$param").unwrap().into_key();
    let marker_map = InnerValue::Map({
        let mut m = new_map();
        m.insert(param, InnerValue::Int(1));
        m
    });
    let bytes = record_bytes(vec![(
        data.clone(),
        InnerValue::List(vec![marker_map.clone()]),
    )]);
    assert_marker_rejected(&tbl, "$param", 0, vec![bytes]).await;

    // Array of arrays of maps — recursion must reach the innermost map.
    let ref_key = interner.touch_ind("$ref").unwrap().into_key();
    let ref_map = InnerValue::Map({
        let mut m = new_map();
        m.insert(ref_key, InnerValue::Int(2));
        m
    });
    let bytes = record_bytes(vec![(
        data,
        InnerValue::List(vec![InnerValue::List(vec![ref_map])]),
    )]);
    assert_marker_rejected(&tbl, "$ref", 0, vec![bytes]).await;
}

/// An ORDINARY key that merely contains `$` (not a reserved marker spelling,
/// here `cost$usd`) must be ACCEPTED — the rejection is exact-marker, not
/// prefix-based. This doubles as valid-path coverage for the id-keyed insert.
#[tokio::test]
async fn idmsgpack_ordinary_dollar_key_accepted() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();
    let cost = interner.touch_ind("cost$usd").unwrap().into_key();
    let name = interner.touch_ind("name").unwrap().into_key();
    let bytes = record_bytes(vec![
        (cost, InnerValue::Int(10)),
        (name, InnerValue::Str("alice".into())),
    ]);
    tbl.interner().persist().await.unwrap();

    let op = idmsgpack_op("t", vec![ByteBuf::from(bytes)]);
    let result = stage_insert(&tbl, &op).await.expect("must be accepted");
    assert_eq!(result.affected, 1, "ordinary '$'-containing key accepted");
}

/// The preflight reports the offending record's index: valid records at
/// indices 0 and 1, a `$cond` marker at index 2 — the error must name the
/// marker and `record 2`, not an earlier record.
#[tokio::test]
async fn idmsgpack_marker_error_reports_third_record_index() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();
    let ok_k = interner.touch_ind("ok").unwrap().into_key();
    let cond = interner.touch_ind("$cond").unwrap().into_key();

    let bytes = vec![
        record_bytes(vec![(ok_k.clone(), InnerValue::Int(1))]),
        record_bytes(vec![(ok_k.clone(), InnerValue::Int(2))]),
        record_bytes(vec![(cond, InnerValue::Int(1))]),
    ];
    assert_marker_rejected(&tbl, "$cond", 2, bytes).await;
}

/// Mixed-op interactive transaction: a single InsertOp carrying one valid
/// named row plus a reserved-marker id-keyed record must fail the whole op —
/// and the failing op must not have staged the otherwise-valid named value.
/// The tx is committed (not rolled back) to prove nothing leaked into the
/// table.
#[tokio::test]
async fn mixed_op_reserved_marker_fails_whole_insert_tx() {
    let (table, repo) = setup_empty_table().await;
    let interner = table.interner().get().await.unwrap();

    // Intern and persist the marker key and the named row's keys BEFORE the
    // tx opens, so the id-keyed bytes carry resolvable key ids.
    let cond = interner.touch_ind("$cond").unwrap().into_key();
    let _name = interner.touch_ind("name").unwrap().into_key();
    table.interner().persist().await.unwrap();

    // The builder transports but cannot encode these ID-keyed records; the
    // exact marker bytes are crafted here via the test encoder helper.
    let marker_bytes = record_bytes(vec![(cond, InnerValue::Int(1))]);

    // Append the marker bytes AFTER the builder's Alice record: the marker
    // is id-keyed record index 1 in the combined op.
    let op = write::insert("users")
        .row(doc().set("name", "Alice").unwrap())
        .row_idmsgpack(ByteBuf::from(marker_bytes))
        .build(dict_scope(&table, &["name"]).await.as_ref())
        .unwrap();

    let (mut tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let err = table
        .execute_insert_tx(&op, &mut tx, true, None, &Actor::System, 0)
        .await
        .expect_err("mixed op with reserved-marker record must fail");
    let msg = format!("{err}");
    assert!(
        msg.contains("$cond"),
        "error text must name reserved marker '$cond': {msg}"
    );
    assert!(
        msg.contains("record 1"),
        "error text must name the offending id-keyed record index: {msg}"
    );

    // Commit the still-live tx — a failed op must not have staged the
    // otherwise-valid named row, so the table stays empty.
    repo.commit_tx(tx).await.unwrap();
    drop(guard);
    assert_eq!(
        table.count().await.unwrap(),
        0,
        "failed mixed op must not stage the valid named value"
    );
}
