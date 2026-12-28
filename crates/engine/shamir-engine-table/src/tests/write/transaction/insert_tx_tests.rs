//! Tests for TableManager::insert_tx (Stage 4.D.6.a) and
//! execute_insert_tx (Stage 4.D.6.c.1).

use crate::TableManager;
use async_trait::async_trait;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_builder::write::field_dictionary::{DictError, FieldResolver};
use shamir_query_builder::{filter, write};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct FailSecondVectorPlan {
    descriptor: shamir_index::descriptor::IndexDescriptor,
    calls: AtomicUsize,
}

#[async_trait]
impl shamir_index::backend::IndexBackend for FailSecondVectorPlan {
    fn descriptor(&self) -> &shamir_index::descriptor::IndexDescriptor {
        &self.descriptor
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn lookup(
        &self,
        _query: shamir_index::backend::IndexQuery,
    ) -> Result<shamir_index::backend::IndexResult, shamir_index::backend::IndexError> {
        Err(shamir_index::backend::IndexError::Backend(
            "not used".into(),
        ))
    }

    async fn rebuild(
        &self,
        _source: Arc<dyn Store>,
    ) -> Result<(), shamir_index::backend::IndexError> {
        Ok(())
    }

    async fn drop_all(&self) -> Result<(), shamir_index::backend::IndexError> {
        Ok(())
    }

    async fn plan_insert_tx(
        &self,
        _rid: RecordId,
        _rec: &(dyn shamir_types::record_view::RecordRef + Sync + '_),
        _tx_id: Option<TxId>,
    ) -> Result<Vec<shamir_index::write_ops::IndexWriteOp>, shamir_index::backend::IndexError> {
        if self.calls.fetch_add(1, Ordering::Relaxed) == 0 {
            Ok(Vec::new())
        } else {
            Err(shamir_index::backend::IndexError::Backend(
                "injected second-row planner failure".into(),
            ))
        }
    }

    async fn staged_vector(
        &self,
        _rid: RecordId,
        _rec: &(dyn shamir_types::record_view::RecordRef + Sync + '_),
    ) -> Option<Vec<f32>> {
        Some(vec![1.0, 2.0])
    }
}

async fn make_table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    TableManager::create("t".into(), data, info).await.unwrap()
}

#[tokio::test]
async fn insert_tx_none_delegates_to_insert() {
    let tbl = make_table().await;
    let rid = tbl
        .insert_tx(&InnerValue::Str("v".into()), None)
        .await
        .unwrap();
    let _ = tbl.get(rid).await.unwrap();
}

#[tokio::test]
async fn insert_tx_some_stages_in_write_set() {
    let tbl = make_table().await;
    let mut tx = TxContext::new(TxId::new(1), 0, 0, IsolationLevel::Snapshot);

    let rid = tbl
        .insert_tx(&InnerValue::Str("staged".into()), Some(&mut tx))
        .await
        .unwrap();

    assert!(
        tbl.get(rid).await.is_err(),
        "staged write must not be in main store"
    );

    let token = tbl.table_token();
    assert!(tx.write_set.contains_key(&token));
    assert_eq!(tx.table_tokens.get(&token), Some(&"t".to_string()));

    assert_eq!(*tx.counter_deltas.get(&token).unwrap(), 1);
}

#[tokio::test]
async fn insert_tx_multiple_same_table() {
    let tbl = make_table().await;
    let mut tx = TxContext::new(TxId::new(2), 0, 0, IsolationLevel::Snapshot);

    let r1 = tbl
        .insert_tx(&InnerValue::Int(1), Some(&mut tx))
        .await
        .unwrap();
    let r2 = tbl
        .insert_tx(&InnerValue::Int(2), Some(&mut tx))
        .await
        .unwrap();
    assert_ne!(r1, r2);

    let token = tbl.table_token();
    assert_eq!(*tx.counter_deltas.get(&token).unwrap(), 2);
    assert_eq!(tx.write_set.len(), 1, "same table = one StagingStore");
}

#[tokio::test]
async fn table_token_is_deterministic() {
    let tbl = make_table().await;
    let t1 = tbl.table_token();
    let t2 = tbl.table_token();
    assert_eq!(t1, t2, "table_token must be deterministic");
    assert_ne!(t1, 0);
}

// ---- Stage 4.D.6.b: update_tx / delete_tx / set_tx ----

#[tokio::test]
async fn update_tx_none_delegates_to_set() {
    let tbl = make_table().await;
    let rid = tbl.insert(&InnerValue::Str("v1".into())).await.unwrap();
    let existed = tbl
        .update_tx(rid, &InnerValue::Str("v2".into()), None)
        .await
        .unwrap();
    assert!(
        !existed,
        "update_tx(None) delegates to set; set returns created=false for existing"
    );
    let v = tbl.get(rid).await.unwrap();
    if let InnerValue::Str(s) = v {
        assert_eq!(s, "v2");
    } else {
        panic!("expected Str");
    }
}

#[tokio::test]
async fn update_tx_some_stages_diff_index_ops() {
    let tbl = make_table().await;
    let rid = tbl.insert(&InnerValue::Str("v1".into())).await.unwrap();

    let mut tx = TxContext::new(TxId::new(10), 0, u64::MAX, IsolationLevel::Snapshot);
    let existed = tbl
        .update_tx(rid, &InnerValue::Str("v2".into()), Some(&mut tx))
        .await
        .unwrap();
    assert!(existed);

    // Main store still has v1 (staged update not applied yet).
    let direct = tbl.get(rid).await.unwrap();
    if let InnerValue::Str(s) = direct {
        assert_eq!(s, "v1", "main store must not be modified before commit");
    }

    // counter_delta = 0 for update.
    let token = tbl.table_token();
    assert_eq!(*tx.counter_deltas.get(&token).unwrap_or(&-1), 0);
}

#[tokio::test]
async fn update_tx_some_on_missing_id_acts_as_insert() {
    let tbl = make_table().await;
    let mut tx = TxContext::new(TxId::new(11), 0, u64::MAX, IsolationLevel::Snapshot);
    let id = RecordId::new();
    let existed = tbl
        .update_tx(id, &InnerValue::Str("new".into()), Some(&mut tx))
        .await
        .unwrap();
    assert!(!existed, "missing id → existed=false");

    // counter_delta = 1 since this acts as insert.
    let token = tbl.table_token();
    assert_eq!(*tx.counter_deltas.get(&token).unwrap(), 1);
}

#[tokio::test]
async fn delete_tx_none_delegates_to_delete() {
    let tbl = make_table().await;
    let rid = tbl.insert(&InnerValue::Str("v".into())).await.unwrap();
    let removed = tbl.delete_tx(rid, None).await.unwrap();
    assert!(removed);
    assert!(tbl.get(rid).await.is_err());
}

#[tokio::test]
async fn delete_tx_some_stages_remove() {
    let tbl = make_table().await;
    let rid = tbl.insert(&InnerValue::Str("v".into())).await.unwrap();

    let mut tx = TxContext::new(TxId::new(20), 0, u64::MAX, IsolationLevel::Snapshot);
    let removed = tbl.delete_tx(rid, Some(&mut tx)).await.unwrap();
    assert!(removed);

    // Main store still has the record (staged remove not applied).
    let _ = tbl.get(rid).await.unwrap();

    let token = tbl.table_token();
    assert_eq!(*tx.counter_deltas.get(&token).unwrap(), -1);
}

#[tokio::test]
async fn delete_tx_some_on_missing_id_returns_false() {
    let tbl = make_table().await;
    let mut tx = TxContext::new(TxId::new(21), 0, u64::MAX, IsolationLevel::Snapshot);
    let id = RecordId::new();
    let removed = tbl.delete_tx(id, Some(&mut tx)).await.unwrap();
    assert!(!removed);

    // No counter delta — nothing was staged.
    let token = tbl.table_token();
    assert!(!tx.counter_deltas.contains_key(&token));
}

#[tokio::test]
async fn set_tx_acts_as_update_tx() {
    let tbl = make_table().await;
    let rid = tbl.insert(&InnerValue::Str("orig".into())).await.unwrap();

    let mut tx = TxContext::new(TxId::new(30), 0, u64::MAX, IsolationLevel::Snapshot);
    let existed = tbl
        .set_tx(rid, &InnerValue::Str("new".into()), Some(&mut tx))
        .await
        .unwrap();
    assert!(existed);
}

/// Test scope: resolves builder spellings through the table's own interner
/// (lookup only — never interns).
struct TblScope<'a> {
    interner: &'a shamir_types::core::interner::Interner,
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

/// Owned dictionary scope (`'static`) for builders that bind their scope as
/// `Rc<dyn FieldResolver>`: snapshots the given spellings' ids from the
/// table's interner (lookup only — never interns).
struct OwnedScope(Vec<(String, u64)>);

impl FieldResolver for OwnedScope {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        self.0
            .iter()
            .find(|(spelling, _)| spelling == name)
            .and_then(|(_, id)| shamir_query_types::read::FieldId::new(*id))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

async fn owned_scope_of(tbl: &TableManager, names: &[&str]) -> std::rc::Rc<OwnedScope> {
    let interner = tbl.interner().get().await.unwrap();
    std::rc::Rc::new(OwnedScope(
        names
            .iter()
            .filter_map(|n| interner.get_ind(*n).map(|k| ((*n).to_string(), k.id())))
            .collect(),
    ))
}

// ---- Stage 4.D.6.c.1: execute_insert_tx ----

#[tokio::test]
async fn execute_insert_tx_stages_all_records() {
    let tbl = make_table().await;
    let scope = scope_of(&tbl).await;
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();
    tbl.interner().persist().await.unwrap();
    let mut tx = TxContext::new(TxId::new(40), 0, u64::MAX, IsolationLevel::Snapshot);

    // W2d: execute_insert_tx now goes through the lens-driven path
    // (insert_tx_many_bytes → RecordView). Records must be maps (the
    // production shape); bare scalars are not valid top-level records.
    let op = write::insert("t")
        .rows([
            write::doc().set("name", "v1").unwrap(),
            write::doc().set("name", "v2").unwrap(),
            write::doc().set("name", "v3").unwrap(),
        ])
        .build(&scope)
        .unwrap();

    let result = tbl
        .execute_insert_tx(
            &op,
            &mut tx,
            true,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 3);
    assert_eq!(result.records.len(), 3);
    for r in &result.records {
        assert!(r.get_value_owned("_id").is_some(), "_id must be attached");
    }

    let token = tbl.table_token();
    assert!(tx.write_set.contains_key(&token));
    assert_eq!(*tx.counter_deltas.get(&token).unwrap(), 3);
}

#[tokio::test]
async fn execute_insert_tx_empty_values() {
    let tbl = make_table().await;
    let scope = scope_of(&tbl).await;
    let mut tx = TxContext::new(TxId::new(41), 0, u64::MAX, IsolationLevel::Snapshot);

    let op = write::insert("t").build(&scope).unwrap();
    let result = tbl
        .execute_insert_tx(
            &op,
            &mut tx,
            true,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 0);
    assert!(result.records.is_empty());
}

// ---- Stage 4.D.6.c.2: execute_update_tx / execute_delete_tx / execute_set_tx ----

#[tokio::test]
async fn execute_update_tx_stages_via_update_tx() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();

    let name_key = interner.touch_ind("name").unwrap().into_key();
    let mut m = new_map();
    m.insert(name_key, InnerValue::Str("bob".into()));
    tbl.interner().persist().await.unwrap();
    let _rid = tbl.insert(&InnerValue::Map(m)).await.unwrap();

    let mut tx = TxContext::new(TxId::new(50), 0, u64::MAX, IsolationLevel::Snapshot);

    let op = write::update("t")
        .set(write::doc().set("name", "alice").unwrap())
        .scoped(owned_scope_of(&tbl, &["name"]).await)
        .build()
        .unwrap();

    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let result = tbl
        .execute_update_tx(
            &op,
            &ctx,
            &mut tx,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 1);

    let token = tbl.table_token();
    assert_eq!(
        *tx.counter_deltas.get(&token).unwrap_or(&-99),
        0,
        "update must not change row count"
    );
}

#[tokio::test]
async fn execute_update_tx_no_match_zero_affected() {
    let tbl = make_table().await;
    {
        tbl.interner()
            .get()
            .await
            .unwrap()
            .touch_ind("name")
            .unwrap();
        tbl.interner().persist().await.unwrap();
    }

    let mut tx = TxContext::new(TxId::new(51), 0, u64::MAX, IsolationLevel::Snapshot);

    let op = write::update("t")
        .set(write::doc().set("name", "alice").unwrap())
        .scoped(owned_scope_of(&tbl, &["name"]).await)
        .build()
        .unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let result = tbl
        .execute_update_tx(
            &op,
            &ctx,
            &mut tx,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 0);
}

#[tokio::test]
async fn execute_delete_tx_stages_via_delete_tx() {
    let tbl = make_table().await;
    let _rid = tbl.insert(&InnerValue::Str("victim".into())).await.unwrap();

    let mut tx = TxContext::new(TxId::new(52), 0, u64::MAX, IsolationLevel::Snapshot);

    let op = write::delete("t")
        .where_(filter::and(vec![]))
        .build()
        .unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let result = tbl
        .execute_delete_tx(
            &op,
            &ctx,
            &mut tx,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 1);
    assert!(result.records.is_empty());

    let token = tbl.table_token();
    assert_eq!(
        *tx.counter_deltas.get(&token).unwrap(),
        -1,
        "delete must decrement counter by 1"
    );
}

#[tokio::test]
async fn execute_delete_tx_no_match_zero_affected() {
    let tbl = make_table().await;

    let mut tx = TxContext::new(TxId::new(53), 0, u64::MAX, IsolationLevel::Snapshot);

    let op = write::delete("t")
        .where_(filter::and(vec![]))
        .build()
        .unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let result = tbl
        .execute_delete_tx(
            &op,
            &ctx,
            &mut tx,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 0);
}

#[tokio::test]
async fn execute_set_tx_insert_path() {
    let tbl = make_table().await;
    {
        let interner = tbl.interner().get().await.unwrap();
        interner.touch_ind("email").unwrap();
        interner.touch_ind("name").unwrap();
        tbl.interner().persist().await.unwrap();
    }
    let mut tx = TxContext::new(TxId::new(60), 0, u64::MAX, IsolationLevel::Snapshot);

    let op = write::upsert("t")
        .key(write::doc().set("email", "a@b.c").unwrap())
        .value(
            write::doc()
                .set("email", "a@b.c")
                .unwrap()
                .set("name", "alice")
                .unwrap(),
        )
        .scoped(owned_scope_of(&tbl, &["email", "name"]).await)
        .build()
        .unwrap();

    let result = tbl
        .execute_set_tx(&op, &mut tx, None, &shamir_types::access::Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(result.affected, 1);
    assert_eq!(result.records.len(), 1);
    assert_eq!(
        result.records[0].get_value_owned("_created"),
        Some(shamir_types::types::value::QueryValue::Bool(true))
    );

    let token = tbl.table_token();
    assert_eq!(*tx.counter_deltas.get(&token).unwrap(), 1);
}

#[tokio::test]
async fn execute_set_tx_update_path() {
    let tbl = make_table().await;

    {
        let interner = tbl.interner().get().await.unwrap();
        let email_key = interner.touch_ind("email").unwrap().into_key();
        let name_key = interner.touch_ind("name").unwrap().into_key();
        let mut m = new_map();
        m.insert(email_key, InnerValue::Str("a@b.c".into()));
        m.insert(name_key, InnerValue::Str("alice".into()));
        tbl.interner().persist().await.unwrap();
        tbl.insert(&InnerValue::Map(m)).await.unwrap();
    }

    let mut tx = TxContext::new(TxId::new(61), 0, u64::MAX, IsolationLevel::Snapshot);

    let op = write::upsert("t")
        .key(write::doc().set("email", "a@b.c").unwrap())
        .value(write::doc().set("name", "bob").unwrap())
        .scoped(owned_scope_of(&tbl, &["email", "name"]).await)
        .build()
        .unwrap();

    let result = tbl
        .execute_set_tx(&op, &mut tx, None, &shamir_types::access::Actor::System, 0)
        .await
        .unwrap();
    assert_eq!(result.affected, 1);
    assert_eq!(
        result.records[0].get_value_owned("_created"),
        Some(shamir_types::types::value::QueryValue::Bool(false))
    );

    let token = tbl.table_token();
    assert_eq!(
        *tx.counter_deltas.get(&token).unwrap_or(&0),
        0,
        "update via set_tx must not change row count"
    );
}

// ---------------------------------------------------------------------------
// W2d Dec/Big invariant: insert QueryValue never yields Dec/Big/Set (msgpack
// source + resolve_computed_record collapses Dec→Str). Both the tree path
// (InnerValue) and the lens path (RecordView) see Str for a decimal-as-string
// field, so index-key extraction agrees. This test proves it.
// ---------------------------------------------------------------------------

/// A decimal-as-string + float record: the lens (RecordView) and the tree
/// (InnerValue) must extract the SAME index leaf for the "price" field,
/// because both decode the msgpack `str` marker to `Str`.
#[tokio::test]
async fn w2d_dec_big_invariant_index_key_parity() {
    let tbl = make_table().await;
    let interner = tbl.interner().get().await.unwrap();
    let price_k = interner.touch_ind("price").unwrap().into_key();
    let price_id = price_k.id();
    let score_k = interner.touch_ind("score").unwrap().into_key();

    // Build an InnerValue map with a decimal-as-string (the form msgpack +
    // resolve_computed_record produces) and a float.
    let mut m = new_map();
    m.insert(price_k, InnerValue::Str("123.45".into())); // Dec → Str on the wire
    m.insert(score_k, InnerValue::F64(99.5));
    let inner = InnerValue::Map(m);
    // Encode to storage bytes (the W2d encoder is byte-identical to
    // to_bytes∘query_value_to_inner_with).
    let bytes = inner.to_bytes().unwrap();
    // Build the lens over the same bytes.
    let view = shamir_types::record_view::RecordView::new(&bytes).unwrap();
    // extract_index_leaves drives materialize_at under the hood — this is
    // what insert_tx_many_bytes uses. Both must agree on the leaf value.
    let def = shamir_index::base_index::index_info_item::IndexInfoItem::new(vec![price_id]);

    let tree_leaves = shamir_index::base_index::index_keys::extract_index_leaves(
        &inner,
        std::slice::from_ref(&def),
    );
    let lens_leaves = shamir_index::base_index::index_keys::extract_index_leaves(
        &view,
        std::slice::from_ref(&def),
    );

    // Both must be Some (the field exists) and equal (both see Str).
    let tree_leaves = tree_leaves.expect("tree: price field must be present");
    let lens_leaves = lens_leaves.expect("lens: price field must be present");
    assert_eq!(
        tree_leaves, lens_leaves,
        "Dec/Big invariant violation: tree sees {:?} but lens sees {:?} for the same record",
        tree_leaves, lens_leaves
    );

    // Both must be Str("123.45") — not Dec(123.45).
    assert_eq!(tree_leaves.len(), 1);
    match &tree_leaves[0] {
        InnerValue::Str(s) => assert_eq!(s, "123.45"),
        other => panic!("expected Str for decimal-as-string, got {:?}", other),
    }
}

/// A second-row index-planner failure must abort the whole `insert_tx_many`
/// batch: no rows and no vectors may remain staged for the transaction.
#[tokio::test]
async fn insert_tx_many_vector_planner_error_stages_nothing() {
    let tbl = make_table().await;
    let descriptor = shamir_index::descriptor::IndexDescriptor::new(
        1,
        "failing_vector",
        1,
        smallvec::smallvec![],
        shamir_index::kind::IndexKind::Vector(Box::new(shamir_index::kind::VectorConfig {
            dim: 2,
            metric: shamir_index::kind::VectorMetric::L2,
            backend: shamir_index::kind::VectorBackendRef::InProcessHnsw {
                ef_construct: 16,
                m: 4,
            },
            quantization: None,
        })),
    );
    let backend = Arc::new(FailSecondVectorPlan {
        descriptor,
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    tbl.index2_registry().insert(backend).await.unwrap();
    let mut tx = TxContext::new(TxId::new(70), 0, u64::MAX, IsolationLevel::Snapshot);

    let result = tbl
        .insert_tx_many(&[InnerValue::Null, InnerValue::Null], &mut tx)
        .await;
    assert!(matches!(
        result,
        Err(shamir_storage::error::DbError::Internal(message))
            if message.contains("injected second-row planner failure")
    ));

    let token = tbl.table_token();
    assert!(
        tx.staged_vectors_for(token).is_none_or(|v| v.is_empty()),
        "no vectors may be staged after the second-row planner failure"
    );
    // #2641: `insert_tx_many` ensures the table's StagingStore (via
    // `ensure_table_staging`) BEFORE the fallible per-row planning loop, so
    // on failure the entry itself remains — assert the staged ROWS are empty
    // via the verified `StagingStore` API instead of write-set membership.
    assert!(
        tx.write_set
            .get(&token)
            .is_none_or(|staging| staging.is_empty()),
        "no rows may be staged after the second-row planner failure"
    );
}

/// #2601 (bytes path): `insert_tx_many_bytes` — the path every transactional
/// wire INSERT/UPSERT takes — must obey the same refusal-and-preservation
/// invariant as the tree-path sibling above. A later row's planner failure
/// refuses the whole statement: neither the earlier rows nor the vectors
/// collected during the fallible loop may stay staged, and a row already
/// lying in the table is preserved untouched.
#[tokio::test]
async fn insert_tx_many_bytes_planner_error_refuses_and_preserves() {
    let tbl = make_table().await;

    // A row committed BEFORE the refused statement must survive it.
    let mut kept_map = new_map();
    kept_map.insert(InternerKey::new(1), InnerValue::Str("kept".into()));
    let kept = tbl
        .insert(&InnerValue::Map(kept_map))
        .await
        .expect("pre-existing row commits");

    // Staged by an EARLIER statement of the same transaction, before the
    // failing index exists: it must survive the refused statement.
    let mut tx = TxContext::new(TxId::new(71), 0, u64::MAX, IsolationLevel::Snapshot);
    let mut earlier_map = new_map();
    earlier_map.insert(InternerKey::new(1), InnerValue::Str("earlier".into()));
    let earlier = tbl
        .insert_tx_many_bytes(&[InnerValue::Map(earlier_map).to_bytes().unwrap()], &mut tx)
        .await
        .expect("the earlier statement stages");

    let descriptor = shamir_index::descriptor::IndexDescriptor::new(
        1,
        "failing_vector",
        1,
        smallvec::smallvec![],
        shamir_index::kind::IndexKind::Vector(Box::new(shamir_index::kind::VectorConfig {
            dim: 2,
            metric: shamir_index::kind::VectorMetric::L2,
            backend: shamir_index::kind::VectorBackendRef::InProcessHnsw {
                ef_construct: 16,
                m: 4,
            },
            quantization: None,
        })),
    );
    let backend = Arc::new(FailSecondVectorPlan {
        descriptor,
        calls: std::sync::atomic::AtomicUsize::new(0),
    });
    tbl.index2_registry().insert(backend).await.unwrap();

    let mut row_map = new_map();
    row_map.insert(InternerKey::new(1), InnerValue::Str("staged".into()));
    let bytes_row = InnerValue::Map(row_map).to_bytes().unwrap();

    let result = tbl
        .insert_tx_many_bytes(&[bytes_row.clone(), bytes_row], &mut tx)
        .await;
    assert!(
        matches!(
            result,
            Err(shamir_storage::error::DbError::Internal(message))
                if message.contains("injected second-row planner failure")
        ),
        "the second row's planner failure must refuse the bytes statement"
    );

    let token = tbl.table_token();
    assert!(
        tx.staged_vectors_for(token).is_none_or(|v| v.is_empty()),
        "#2601: the vector collected from row 1 of the refused bytes \
         statement must not stay staged"
    );
    let staging = tx
        .write_set
        .get(&token)
        .expect("the earlier statement's staging");
    assert_eq!(
        staging.len(),
        1,
        "#2601: no row of the refused bytes statement may stay staged, and the \
         earlier statement's row must"
    );
    assert!(
        staging.staged_op(&earlier[0].to_bytes()).is_some(),
        "the staged row is the earlier statement's"
    );

    // Preservation: the pre-existing row is untouched by the refusal.
    let kept_after = tbl
        .get(kept)
        .await
        .expect("the pre-existing row must survive the refused statement");
    let mut expected = new_map();
    expected.insert(InternerKey::new(1), InnerValue::Str("kept".into()));
    assert_eq!(
        kept_after,
        InnerValue::Map(expected),
        "the preserved row must still read back unchanged"
    );
    drop(tx);
}

/// RV-FUNCLIB-5FA455F7: inside one tx, `insert_tx_many`'s batch-local
/// `batch_seen` map must key rows by the CANONICAL unique key —
/// F64(1.0) then Int(1) in one tx batch is a duplicate and stages
/// nothing; two NaN rows in one tx batch succeed.
#[tokio::test]
async fn rv_funclib_5fa455f7_tx_batch_dup_canonical_key() {
    let tbl = make_table().await;
    tbl.create_unique_index("by_id", &["id"]).await.unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let id_key = interner.touch_ind("id").unwrap().into_key();
    let mk = |n: InnerValue| -> InnerValue {
        let mut m = new_map();
        m.insert(id_key.clone(), n);
        InnerValue::Map(m)
    };

    let mut tx = TxContext::new(TxId::new(30), 0, u64::MAX, IsolationLevel::Snapshot);
    let dup = vec![mk(InnerValue::F64(1.0)), mk(InnerValue::Int(1))];
    let res = tbl.insert_tx_many(&dup, &mut tx).await;
    assert!(
        matches!(res, Err(shamir_storage::error::DbError::DuplicateKey(_))),
        "F64(1.0) + Int(1) in one tx batch must be a unique conflict"
    );
    assert!(
        !tx.write_set.contains_key(&tbl.table_token()),
        "rejected batch must stage nothing"
    );

    // Two NaN rows in the same tx: NaN claims no unique key — succeed.
    let nans = vec![mk(InnerValue::F64(f64::NAN)), mk(InnerValue::F64(f64::NAN))];
    let ids = tbl.insert_tx_many(&nans, &mut tx).await.unwrap();
    assert_eq!(ids.len(), 2, "NaN rows must not false-conflict");
    assert!(
        tx.write_set.contains_key(&tbl.table_token()),
        "successful NaN batch must stage both rows"
    );
}

// ---- fklg (#2345): table-layer literal guard for records_idmsgpack ----

/// Pre-encoded bytes are the documented serde-wire exception: a builder
/// cannot express an executable operand value, so the hostile record BIN is
/// hand-assembled and spliced into `records_idmsgpack` exactly the way a
/// caller that bypasses the batch runner's template resolution would.
fn executable_value_record_bytes(field_id: u64) -> Vec<u8> {
    let mut map = shamir_types::types::common::TMap::default();
    map.insert(
        FieldId::new(field_id).unwrap(),
        DVal::Executable(FilterValue::Param {
            slot: BindingSlot(0),
        }),
    );
    wire_encode(&DVal::Map(map)).unwrap()
}

fn top_level_executable_record_bytes() -> Vec<u8> {
    wire_encode(&DVal::Executable(FilterValue::Param {
        slot: BindingSlot(0),
    }))
    .unwrap()
}

#[tokio::test]
async fn execute_insert_tx_refuses_executable_value_in_preencoded_record() {
    let tbl = make_table().await;
    let scope = scope_of(&tbl).await;
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();
    let name_id = scope.field("name").unwrap().get();

    // RED-then-green: BEFORE the guard this op staged the EXT +1 payload
    // verbatim (executable node stored as data). AFTER the guard the whole
    // op is refused with a typed error naming the field id and the marker.
    let mut hostile_op = write::insert("t")
        .rows([write::doc().set("name", "literal").unwrap()])
        .build(&scope)
        .unwrap();
    hostile_op
        .records_idmsgpack
        .push(serde_bytes::ByteBuf::from(executable_value_record_bytes(
            name_id,
        )));
    let mut tx = TxContext::new(TxId::new(70), 0, u64::MAX, IsolationLevel::Snapshot);
    let err = tbl
        .execute_insert_tx(
            &hostile_op,
            &mut tx,
            true,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap_err();
    let message = format!("{err:?}");
    assert!(
        matches!(err, DbError::Validation(ref m)
            if m.contains("executable operand")
                && m.contains("field id")
                && m.contains(&name_id.to_string())),
        "expected a typed executable-operand refusal naming field id {name_id}, got {message}"
    );
    // Fail-closed: nothing was staged.
    assert!(
        !tx.write_set.contains_key(&tbl.table_token()),
        "a refused op must stage nothing"
    );

    // A plain literal record still inserts through the same path.
    let literal_op = write::insert("t")
        .rows([write::doc().set("name", "literal").unwrap()])
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(71), 0, u64::MAX, IsolationLevel::Snapshot);
    let result = tbl
        .execute_insert_tx(
            &literal_op,
            &mut tx,
            true,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 1);
}

#[tokio::test]
async fn execute_insert_tx_refuses_top_level_executable_record() {
    let tbl = make_table().await;
    let scope = scope_of(&tbl).await;
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();
    let mut op = write::insert("t")
        .rows([write::doc().set("name", "literal").unwrap()])
        .build(&scope)
        .unwrap();
    op.records_idmsgpack.push(serde_bytes::ByteBuf::from(
        top_level_executable_record_bytes(),
    ));
    let mut tx = TxContext::new(TxId::new(72), 0, u64::MAX, IsolationLevel::Snapshot);
    let err = tbl
        .execute_insert_tx(
            &op,
            &mut tx,
            true,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, DbError::Validation(ref m)
            if m.contains("executable operand") && m.contains("record top level")),
        "expected a typed top-level executable-operand refusal, got {err:?}"
    );
}
