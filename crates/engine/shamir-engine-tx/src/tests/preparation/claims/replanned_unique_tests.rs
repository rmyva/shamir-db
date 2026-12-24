//! Postings re-planned at commit keep a unique value with its new owner.

use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::InnerValue;

use crate::repo::repo_instance::RepoInstance;
use crate::repo::repo_types::BoxRepo;
use crate::table::table_manager::TableManager;
use crate::table::TableConfig;

fn make_repo() -> RepoInstance {
    let repo = Arc::new(InMemoryRepo::new());
    RepoInstance::new("test".into(), BoxRepo::InMemory(repo), Vec::new())
}

async fn key_id(tbl: &TableManager, name: &str) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

fn record_with_int(key: u64, val: i64) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(InternerKey::new(key), InnerValue::Int(val));
    InnerValue::Map(m)
}

/// One transaction frees a unique value and another row takes it, and an index
/// created before the commit makes it re-plan the postings: the new owner's
/// entry must survive the old owner's removal.
#[tokio::test]
async fn a_replanned_commit_keeps_the_entry_of_a_value_taken_again() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let k = key_id(&tbl, "k").await;
    key_id(&tbl, "other").await;
    tbl.create_unique_index("by_k", &["k"]).await.unwrap();
    let first = tbl.insert(&record_with_int(k, 1)).await.unwrap();
    let second = tbl.insert(&record_with_int(k, 2)).await.unwrap();

    let (mut tx, _g) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    // `first` is staged before the value is freed, so it is re-planned first.
    tbl.update_tx(first, &record_with_int(k, 3), Some(&mut tx))
        .await
        .unwrap();
    tbl.delete_tx(second, Some(&mut tx)).await.unwrap();
    tbl.update_tx(first, &record_with_int(k, 2), Some(&mut tx))
        .await
        .unwrap();
    repo.create_index("t", "by_other", &["other"])
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();

    assert!(
        tbl.insert(&record_with_int(k, 2)).await.is_err(),
        "the value taken again must still be refused to a third row"
    );
}
