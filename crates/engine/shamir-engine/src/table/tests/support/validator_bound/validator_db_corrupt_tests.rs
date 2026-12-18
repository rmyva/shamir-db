//! Decode-error fail-closed proofs for `ValidatorDb` (moved out of
//! `validator_db_tests.rs` for the 1000-line layout ratchet); reuses the
//! shared `setup()` fixture from that module.

use bytes::Bytes;
use shamir_query_types::TableRef;
use shamir_storage::error::DbError;
use shamir_storage::types::RecordKey;
use shamir_tx::IsolationLevel;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::table::TableManager;
use crate::table::TableResolver;

use super::validator_db_tests::{field_id, setup};

// ═══════════════════════════════════════════════════════════════════════════
// Decode-error fail-closed fix — the twin of F-65/#891's read-error fix,
// applied to `ValidatorDb::record_field_matches_by_id`'s two-step decode
// (`RecordView`, falling back to `InnerValue`). Previously, a row whose
// bytes failed BOTH decode attempts was silently treated as "no match" and
// the scan continued past it — for `exists_in`/`exists_in_table` (FK check)
// this could wrongly report "referenced parent does not exist" (spurious FK
// rejection); for `exists_in_self` (unique check) it could wrongly report
// "no duplicate" and let one through. After the fix, a genuinely corrupt
// row aborts the scan with `Err(DbError::Codec)` instead.
//
// `list_stream`/`list_stream_tx` (unlike `collect_parent_values`'s
// WHERE-filtered scans in `fk_restrict.rs`/`fk_on_update.rs`/`fk_actions.rs`)
// have NO upstream filter-decode gate — every row's bytes reach
// `record_field_matches` directly, so corrupting a row here is directly
// reachable through `ValidatorDb`'s public API without any extra
// fault-injection seam.
// ═══════════════════════════════════════════════════════════════════════════

/// Insert a `{ref_id: <value>}` row directly through `TableManager::insert`
/// (bypassing the batch/validator pipeline — this test targets `ValidatorDb`
/// directly) and return its `RecordId`.
async fn insert_ref_id_row(table: &TableManager, ref_id: i64) -> RecordId {
    let interner = table.interner().get().await.unwrap();
    let ref_id_key = interner.touch_ind("ref_id").unwrap().into_key();
    table.interner().persist().await.unwrap();
    let mut m = new_map();
    m.insert(ref_id_key, InnerValue::Int(ref_id));
    table.insert(&InnerValue::Map(m)).await.unwrap()
}

/// Overwrite `id`'s stored bytes with a lone msgpack bin8 marker (`0xc4`)
/// with no length byte behind it — undecodable by BOTH `RecordView::new`
/// (not a map-header byte) and the `InnerValue::from_bytes` fallback
/// (`UnexpectedEof`). Same fixture as
/// `corrupt_record_byte_path_tests.rs::undecodable_bytes`.
async fn corrupt_row(table: &TableManager, id: RecordId) {
    let key = RecordKey::from_slice(id.as_bytes());
    let corrupt = Bytes::from_static(b"\xc4");
    // Repo-backed tables (`RepoInstance`/`BoxRepoFactory::in_memory()`, as
    // built by `setup()` here) are MVCC-backed — `list_stream`/`list_stream`
    // reads for such a table go through `MvccStore::current_stream`, NOT the
    // raw `data_store`, so corrupting via `data_store().set(..)` alone would
    // be invisible to the scan. Write through the MVCC store when present
    // (mirrors `corrupt_record_byte_path_tests.rs::corrupt_in_place_mvcc`);
    // fall back to the raw store for a non-MVCC table.
    if let Some(mvcc) = table.mvcc_store() {
        mvcc.set_versioned(key, corrupt).await.unwrap();
    } else {
        table.data_store().set(key, corrupt).await.unwrap();
    }
}

#[tokio::test]
async fn exists_in_table_fails_closed_on_decode_corrupt_row() {
    let (resolver, child) = setup().await;
    let parent = resolver.resolve(&TableRef::new("parent")).await.unwrap();

    // A valid row that does NOT match the probed value (99) — the scan must
    // continue past it and reach the corrupt row below.
    insert_ref_id_row(&parent, 1).await;

    // A row that, once corrupted, can never match ANY value — but the scan
    // must fail closed rather than silently treat it as "no match" and keep
    // going.
    let corrupt_id = insert_ref_id_row(&parent, 2).await;
    corrupt_row(&parent, corrupt_id).await;

    let (tx, _guard) = resolver
        .repo
        .begin_tx(IsolationLevel::Snapshot)
        .await
        .unwrap();
    let ref_id_id = field_id(&parent, "ref_id").await;
    let vdb = shamir_engine_table::validator_bound::validator_db::ValidatorDb::new(
        &tx,
        &child,
        Some(&resolver),
    );

    let result = vdb
        .exists_in(&TableRef::new("parent"), ref_id_id, &QueryValue::Int(99))
        .await;

    let err = result.expect_err(
        "a genuinely decode-corrupt row in the FK target table must abort \
         exists_in/exists_in_table with Err, not silently report no-match \
         and keep scanning",
    );
    assert!(
        matches!(err, DbError::Codec(_)),
        "expected DbError::Codec, got: {err:?}"
    );
}

#[tokio::test]
async fn exists_in_self_fails_closed_on_decode_corrupt_row() {
    let (resolver, _child) = setup().await;
    let table = resolver.resolve(&TableRef::new("child")).await.unwrap();

    // A valid row that does NOT match the probed value (99).
    insert_ref_id_row(&table, 1).await;

    // A row that, once corrupted, must fail the unique scan closed.
    let corrupt_id = insert_ref_id_row(&table, 2).await;
    corrupt_row(&table, corrupt_id).await;

    let (tx, _guard) = resolver
        .repo
        .begin_tx(IsolationLevel::Snapshot)
        .await
        .unwrap();
    let ref_id_id = field_id(&table, "ref_id").await;
    let vdb = shamir_engine_table::validator_bound::validator_db::ValidatorDb::new(
        &tx,
        &table,
        Some(&resolver),
    );

    let result = vdb
        .exists_in_self(ref_id_id, &QueryValue::Int(99), None)
        .await;

    let err = result.expect_err(
        "a genuinely decode-corrupt row in the self-table unique scan must \
         abort exists_in_self with Err, not silently report no-duplicate \
         and keep scanning",
    );
    assert!(
        matches!(err, DbError::Codec(_)),
        "expected DbError::Codec, got: {err:?}"
    );
}
