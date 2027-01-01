//! Engine-level cold-reopen regression for prefix-only WAL cleanup.

use std::path::Path;

use bytes::Bytes;
use shamir_index::base_index::index_keys::{build_index_key, build_posting_key};
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_wal::{SegmentSet, WalEntryV2, WalOpV2};

use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::TableConfig;

async fn interned_id(table: &crate::table::TableManager, name: &str) -> u64 {
    let interner = table.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
    }
}

fn record(field_id: u64, value: &str) -> InnerValue {
    let mut fields = new_map_wc(1);
    fields.insert(InternerKey::new(field_id), InnerValue::Str(value.into()));
    InnerValue::Map(fields)
}

fn entry(txn_id: u64, version: u64, ops: Vec<WalOpV2>) -> WalEntryV2 {
    WalEntryV2::new(txn_id, crate::repo::repo_token("main"), ops).with_commit_version(version)
}

async fn open(backing: &Path) -> RepoInstance {
    RepoInstance::from_factory(
        "main".into(),
        BoxRepoFactory::fjall_raw(backing.to_path_buf()),
        vec![TableConfig::new("items").with_indexes()],
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn pinned_front_keeps_later_index_posting_through_real_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let backing = dir.path().join("data");
    std::fs::create_dir_all(&backing).unwrap();

    // Persist an actual base-index definition before constructing the crash WAL.
    let repo = open(&backing).await;
    let table = repo.get_table("items").await.unwrap();
    table.create_index("by_value", &["value"]).await.unwrap();
    let field_id = interned_id(&table, "value").await;
    let index_id = interned_id(&table, "by_value").await;
    table.flush_metadata().await.unwrap();
    repo.flush_buffers().await.unwrap();
    repo.stop_journal_writer_for_test().await.unwrap();
    drop(table);
    repo.close_for_reopen().await;

    let old_rid = RecordId([0x31; 16]);
    let old_record = record(field_id, "older");
    let current_record = record(field_id, "current");
    let old_key = build_posting_key(
        &build_index_key(false, index_id, &[InnerValue::Str("older".into())])
            .unwrap()
            .to_bytes(),
        &old_rid,
    );
    let current_key = build_posting_key(
        &build_index_key(false, index_id, &[InnerValue::Str("current".into())])
            .unwrap()
            .to_bytes(),
        &old_rid,
    );
    let table_token = crate::table::table_token_for("items");

    // Keep the zero-version pin and the older posting together in segment 0.
    // The later version-2 posting lands in segment 1, which the old filter-based
    // cleaner deleted despite the pinned segment at the front.
    let zero = entry(10, 0, Vec::new());
    let older = entry(
        11,
        1,
        vec![
            WalOpV2::Put {
                table_id_interned: table_token,
                rid: old_rid,
                body: old_record.to_bytes().unwrap(),
            },
            WalOpV2::IndexPut {
                table_id_interned: table_token,
                idx_id: 0,
                key: old_key.clone(),
                value: Bytes::new(),
            },
        ],
    );
    let current = entry(
        12,
        2,
        vec![
            WalOpV2::IndexDel {
                table_id_interned: table_token,
                idx_id: 0,
                key: old_key.clone(),
            },
            WalOpV2::IndexPut {
                table_id_interned: table_token,
                idx_id: 0,
                key: current_key,
                value: Bytes::new(),
            },
            WalOpV2::Put {
                table_id_interned: table_token,
                rid: old_rid,
                body: current_record.to_bytes().unwrap(),
            },
        ],
    );

    let wal_dir = backing.with_file_name("data.shamirwal");
    let segments = SegmentSet::open(wal_dir.clone(), 1).await.unwrap();
    segments
        .append_batch(vec![zero.encode().unwrap(), older.encode().unwrap()], 1)
        .await
        .unwrap();
    segments
        .append_batch(vec![current.encode().unwrap()], 2)
        .await
        .unwrap();
    drop(segments);

    // Rebuild segment metadata from disk, run cleanup at the version ceiling,
    // then exercise the actual repository factory-reopen/recovery path.
    let segments = SegmentSet::open(wal_dir, 1).await.unwrap();
    let deleted = segments.truncate_below(2).await.unwrap();
    let segment_entries = segments.replay().await.unwrap();
    drop(segments);

    let reopened = open(&backing).await;
    let retained = reopened.repo_wal().await.unwrap().recover().await.unwrap();
    let reopened_table = reopened.get_table("items").await.unwrap();
    let hits = reopened_table
        .lookup_by_index("by_value", &[InnerValue::Str("current".into())])
        .await
        .unwrap();
    assert_eq!(hits, std::collections::BTreeSet::from([old_rid]));
    let old_hits = reopened_table
        .lookup_by_index("by_value", &[InnerValue::Str("older".into())])
        .await
        .unwrap();
    assert!(
        old_hits.is_empty(),
        "the old posting must be removed on replay"
    );
    assert!(
        segment_entries
            .iter()
            .any(|entry| entry.commit_version == 2),
        "the later segment must remain in the SegmentSet replay after cleanup"
    );
    assert!(
        retained.iter().any(|entry| entry.commit_version == 2),
        "the later WAL segment must survive cleanup behind the pinned front"
    );
    assert_eq!(
        deleted, 0,
        "the pinned prefix must block later segment cleanup"
    );
    reopened.stop_journal_writer_for_test().await.unwrap();
}
