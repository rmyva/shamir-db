//! Statement-level atomicity for tx vector staging (#2601): ONE multi-row
//! batch insert (`insert_tx_many`) carrying vectors, refused HALF WAY — a
//! later row is refused after earlier rows of the SAME statement already
//! staged their vectors — must leave NO staged vectors behind.
//!
//! The neighbour control pins the normal path: the same statement fully
//! valid stages all N vectors (they are what commit promotes).
//!
//! Staging/rollback mechanism (read before writing these):
//!  * `insert_tx_many` COLLECTS the vectors during its fallible per-row
//!    planning loop (`shamir-engine-table/src/table_manager/transactions/
//!    tx_insert.rs`) and stages them — with the rows — only AFTER the last
//!    fallible step of the statement, so a mid-statement refusal via `?`
//!    leaves neither the rows nor their vectors (#2601).
//!  * The only refusal coverage elsewhere is the engine batch runner's
//!    `finish_batch(false)` → `rollback_only` flag
//!    (`shamir-tx/src/tx/tx_context.rs::finish_batch` /
//!    `is_rollback_only`), which makes a later COMMIT refuse — it does not
//!    clear `tx.staged_vectors`.

use std::sync::Arc;

use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::InnerValue;

use crate::repo::repo_instance::RepoInstance;
use crate::repo::repo_types::BoxRepo;
use crate::table::TableConfig;

fn make_repo() -> RepoInstance {
    let repo = Arc::new(InMemoryRepo::new());
    RepoInstance::new("test".into(), BoxRepo::InMemory(repo), Vec::new())
}

async fn field_id(tbl: &crate::table::TableManager, name: &str) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

fn embedding_path(emb_id: u64) -> IdPath {
    IdPath::new(vec![FieldId::new(emb_id).unwrap()]).unwrap()
}

fn vector_index_op(embedding: IdPath) -> CreateIndexOp {
    CreateIndexOp {
        create_index: "vec_idx".into(),
        table: "vecs".into(),
        fields: vec![embedding],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("vector".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: Some(3),
        vector_metric: Some("cosine".into()),
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

fn vec_record(emb_key_id: u64, vec: &[f64]) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(
        InternerKey::new(emb_key_id),
        InnerValue::List(vec.iter().map(|f| InnerValue::F64(*f)).collect()),
    );
    InnerValue::Map(m)
}

async fn vecs_table() -> (RepoInstance, crate::table::TableManager) {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("vecs"));
    let tbl = repo.get_table("vecs").await.unwrap();
    let emb_id = field_id(&tbl, "embedding").await;
    tbl.create_index_v2(&vector_index_op(embedding_path(emb_id)))
        .await
        .unwrap();
    (repo, tbl)
}

/// #2601 (statement-level): ONE `insert_tx_many` statement, 3 rows with
/// vectors; row 3 carries a WRONG-DIM embedding (2 numbers against the
/// index's dim 3) and is refused by the vector backend's admission rule
/// — AFTER rows 1 and 2 of the SAME statement already staged their
/// vectors via `tx.stage_vector`.
///
/// The refusal must surface AND the statement's earlier staged vector
/// work must be rolled back with it: after the refusal NO staged vectors
/// remain in the tx.
///
/// RED on the current code: `insert_tx_many` stages rows 1..k-1 inside
/// its row loop and returns the later row's error via `?` without
/// un-staging — `tx.staged_vectors_for(token)` still holds the 2 earlier
/// vectors (the only refusal coverage is the engine batch runner's
/// `rollback_only` flag, which gates a later COMMIT but never clears the
/// staging). A direct caller that ignores the error and commits would
/// promote the refused statement's first rows.
#[tokio::test]
async fn tx_batch_insert_refused_midway_rolls_back_staged_vectors() {
    let (repo, tbl) = vecs_table().await;
    let emb_id = field_id(&tbl, "embedding").await;
    let token = tbl.table_token();

    // ONE statement: rows 1-2 valid (dim 3), row 3 degenerate (dim 2 —
    // refused by the vector admission rule `check_vector`).
    let rows = vec![
        vec_record(emb_id, &[1.0, 0.0, 0.0]),
        vec_record(emb_id, &[0.0, 1.0, 0.0]),
        vec_record(emb_id, &[0.5, 0.2]), // wrong dim — refused mid-statement
    ];

    let (mut tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let result = tbl.insert_tx_many(&rows, &mut tx).await;

    // The refusal must surface.
    assert!(
        result.is_err(),
        "the wrong-dim row must refuse the statement; got {:?}",
        result.map(|ids| ids.len())
    );

    // …and NEITHER half of the statement may survive it: no staged vectors
    // from rows 1..k-1 (#2601) and no staged rows either.
    let staged = tx.staged_vectors_for(token).unwrap_or(&[]);
    assert!(
        staged.is_empty(),
        "#2601: a statement refused half way must leave no staged vectors — \
         rows 1..k-1 of the SAME statement were rolled back with it; found \
         {} staged vector(s): {:?}",
        staged.len(),
        staged
    );
    assert!(
        tx.staged_vector_deletes_for(token)
            .map(<[_]>::is_empty)
            .unwrap_or(true),
        "no staged vector deletes may survive the refused statement either"
    );
    assert!(
        tx.write_set
            .get(&token)
            .is_none_or(shamir_tx::StagingStore::is_empty),
        "#2601: the refused statement must leave neither its rows nor its \
         vectors — no row staging may survive it"
    );
    drop(tx);
    drop(guard);
}

/// #2601 (statement scoping): an EARLIER, fully-valid statement of the SAME
/// transaction keeps its staging when a LATER statement is refused half way.
/// Statement 1 stages 3 rows + 3 vectors; statement 2 (rows 4-6, row 6
/// wrong-dim) refuses; statement 1's 3 rows and 3 vectors must still be
/// present — the repair scopes the vector staging to the statement, not to
/// the transaction.
#[tokio::test]
async fn tx_earlier_statement_keeps_staging_when_later_statement_refused() {
    let (repo, tbl) = vecs_table().await;
    let emb_id = field_id(&tbl, "embedding").await;
    let token = tbl.table_token();

    let ok_rows = vec![
        vec_record(emb_id, &[1.0, 0.0, 0.0]),
        vec_record(emb_id, &[0.0, 1.0, 0.0]),
        vec_record(emb_id, &[0.0, 0.0, 1.0]),
    ];
    let bad_rows = vec![
        vec_record(emb_id, &[0.5, 0.5, 0.5]),
        vec_record(emb_id, &[0.9, 0.1]), // wrong dim — refused mid-statement
    ];

    let (mut tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let ids1 = tbl.insert_tx_many(&ok_rows, &mut tx).await.unwrap();
    assert_eq!(ids1.len(), 3);

    assert!(
        tbl.insert_tx_many(&bad_rows, &mut tx).await.is_err(),
        "the wrong-dim row of statement 2 must refuse it"
    );

    // Statement 1 keeps its rows AND its vectors.
    let staged = tx.staged_vectors_for(token).unwrap_or(&[]);
    assert_eq!(
        staged.len(),
        3,
        "#2601: an earlier statement's staged vectors survive a later \
         statement's refusal"
    );
    for rid in &ids1 {
        assert!(
            staged.iter().any(|(srid, _)| srid == rid),
            "earlier statement's rid {rid:?} must keep its staged vector"
        );
    }
    let staging = tx.write_set.get(&token).expect("statement 1 staged rows");
    for rid in &ids1 {
        assert!(
            staging.staged_op(rid.as_bytes()).is_some(),
            "earlier statement's row {rid:?} must remain staged"
        );
    }
    drop(tx);
    drop(guard);
}

/// Control (the neighbouring fully-valid path): the SAME statement with
/// all three rows valid stages all 3 vectors — this is the normal case
/// the commit promote consumes. Passes on current and fixed code alike;
/// it guards the red test against a "fix" that clears staging too
/// eagerly (e.g. on success).
#[tokio::test]
async fn tx_batch_insert_fully_valid_stages_all_vectors() {
    let (repo, tbl) = vecs_table().await;
    let emb_id = field_id(&tbl, "embedding").await;
    let token = tbl.table_token();

    let rows = vec![
        vec_record(emb_id, &[1.0, 0.0, 0.0]),
        vec_record(emb_id, &[0.0, 1.0, 0.0]),
        vec_record(emb_id, &[0.0, 0.0, 1.0]),
    ];

    let (mut tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let ids = tbl.insert_tx_many(&rows, &mut tx).await.unwrap();
    assert_eq!(ids.len(), 3, "all three rows must stage and get ids");

    let staged = tx.staged_vectors_for(token).unwrap_or(&[]);
    assert_eq!(
        staged.len(),
        3,
        "the fully-valid statement must stage all 3 vectors (the normal \
         path the commit promote consumes)"
    );
    for (rid, expected) in ids
        .iter()
        .zip([[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]])
    {
        let hit = staged
            .iter()
            .find(|(srid, _)| srid == rid)
            .unwrap_or_else(|| panic!("rid {rid:?} must be staged"));
        assert_eq!(hit.1, expected, "the staged vector must match the row");
    }
    repo.commit_tx(tx).await.unwrap();
    drop(guard);
}
