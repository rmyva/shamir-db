//! A lookup answers a plan only while the planned definition still stands.

use crate::TableManager;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

/// A table with one row `{city: "a", other: "b"}`, and the id of `city`.
async fn table_with_row() -> (TableManager, u64) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let city = interner.touch_ind("city").unwrap().into_key();
    let other = interner.touch_ind("other").unwrap().into_key();
    let city_id = city.id();
    tbl.interner().persist().await.unwrap();
    let mut row = new_map();
    row.insert(city, InnerValue::Str("a".to_owned()));
    row.insert(other, InnerValue::Str("b".to_owned()));
    tbl.insert(&InnerValue::Map(row)).await.unwrap();
    (tbl, city_id)
}

#[tokio::test]
async fn a_regular_plan_is_not_answered_after_drop_rename_or_recreate() {
    let (tbl, city) = table_with_row().await;
    let value = [InnerValue::Str("a".to_owned())];
    tbl.create_index("idx", &["city"]).await.unwrap();
    let planned = tbl.plan_single_field_index(&[city]).unwrap();
    let manager = tbl.index_manager_ref();
    assert_eq!(
        manager
            .lookup_planned(planned, &value)
            .await
            .unwrap()
            .unwrap()
            .len(),
        1
    );

    tbl.rename_index("idx", "idx_renamed", None).await.unwrap();
    assert!(manager
        .lookup_planned(planned, &value)
        .await
        .unwrap()
        .is_none());

    let planned = tbl.plan_single_field_index(&[city]).unwrap();
    tbl.drop_index("idx_renamed", None).await.unwrap();
    assert!(manager
        .lookup_planned(planned, &value)
        .await
        .unwrap()
        .is_none());

    // The same name on another field holds no posting for this value.
    tbl.create_index("idx_renamed", &["other"]).await.unwrap();
    assert!(manager
        .lookup_planned(planned, &value)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn a_sorted_plan_is_not_current_after_drop_rename_or_recreate() {
    let (tbl, city) = table_with_row().await;
    let plan = |tbl: &TableManager| {
        tbl.sorted_indexes()
            .find_by_field_ready(&[city])
            .unwrap()
            .planned()
    };
    tbl.create_sorted_index("idx", &["city"]).await.unwrap();
    let planned = plan(&tbl);
    assert!(tbl.sorted_indexes().is_current(planned));

    tbl.rename_index("idx", "idx_renamed", None).await.unwrap();
    assert!(!tbl.sorted_indexes().is_current(planned));

    let planned = plan(&tbl);
    tbl.drop_sorted_index("idx_renamed", None).await.unwrap();
    assert!(!tbl.sorted_indexes().is_current(planned));
    tbl.create_sorted_index("idx_renamed", &["other"])
        .await
        .unwrap();
    assert!(!tbl.sorted_indexes().is_current(planned));
}
