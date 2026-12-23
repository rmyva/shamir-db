//! `repair()` keeps every index definition and serves no partial index.

use crate::TableManager;
use shamir_index::base_index::backfill_pause_hook::BackfillPauseHook;
use shamir_index::IndexState;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

async fn insert_row(tbl: &TableManager, city: &str, email: &str, age: i64) -> RecordId {
    let interner = tbl.interner().get().await.unwrap();
    let mut row = new_map();
    row.insert(
        interner.touch_ind("city").unwrap().into_key(),
        InnerValue::Str(city.to_owned()),
    );
    row.insert(
        interner.touch_ind("email").unwrap().into_key(),
        InnerValue::Str(email.to_owned()),
    );
    row.insert(
        interner.touch_ind("age").unwrap().into_key(),
        InnerValue::Int(age),
    );
    tbl.interner().persist().await.unwrap();
    tbl.insert(&InnerValue::Map(row)).await.unwrap()
}

#[tokio::test]
async fn a_failed_repair_keeps_every_definition() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), Arc::clone(&data), info)
        .await
        .unwrap();
    tbl.create_index("by_city", &["city"]).await.unwrap();
    tbl.create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    tbl.create_sorted_index("by_age", &["age"]).await.unwrap();
    let id = insert_row(&tbl, "a", "a@x", 1).await;

    // A duplicate the write path would refuse, so the unique rebuild fails.
    let bytes = data.get(id.to_bytes().into()).await.unwrap();
    data.set(RecordId::new().to_bytes().into(), bytes)
        .await
        .unwrap();

    assert!(tbl.repair().await.is_err());
    assert_eq!(tbl.index_manager_ref().iter_indexes().count(), 1);
    assert_eq!(tbl.index_manager_ref().iter_unique_indexes().count(), 1);
    assert_eq!(tbl.sorted_indexes().iter_indexes().len(), 1);
}

#[tokio::test]
async fn a_read_during_repair_does_not_take_the_regular_index() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    tbl.create_index("by_city", &["city"]).await.unwrap();
    tbl.create_sorted_index("by_age", &["age"]).await.unwrap();
    let id = insert_row(&tbl, "a", "a@x", 1).await;
    let name = tbl
        .index_manager_ref()
        .iter_indexes()
        .next()
        .unwrap()
        .name_interned;
    let city = [InnerValue::Str("a".to_owned())];

    let hook = Arc::new(BackfillPauseHook::new());
    tbl.index_manager_ref()
        .set_create_index_backfill_hook(Some(Arc::clone(&hook)));
    let repairing = tbl.clone();
    let repair = tokio::spawn(async move { repairing.repair().await });
    hook.wait_until_parked().await;

    let def = tbl.index_manager_ref().get_index_definition(name).unwrap();
    assert_eq!(def.state, IndexState::Building);
    assert!(tbl
        .index_manager_ref()
        .lookup_by_index(name, &city)
        .await
        .unwrap()
        .is_none());
    assert_eq!(tbl.sorted_indexes().iter_indexes().len(), 1);

    tbl.index_manager_ref().set_create_index_backfill_hook(None);
    hook.release();
    repair.await.unwrap().unwrap();

    let found = tbl
        .index_manager_ref()
        .lookup_by_index(name, &city)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.as_ref(), &[id]);
    let sorted = tbl.sorted_indexes().iter_indexes()[0].clone();
    assert_eq!(sorted.state, IndexState::Ready);
    assert_eq!(
        tbl.sorted_indexes()
            .lookup_range(sorted.name_interned, None, None)
            .await
            .unwrap(),
        vec![id]
    );
}
