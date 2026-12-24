//! A tree handed to the engine is indexed as the stored row reads back.

use std::sync::Arc;

use rust_decimal::Decimal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use crate::table::TableManager;

#[tokio::test]
async fn a_decimal_has_one_index_key_from_the_tree_and_from_the_row() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let price = interner.touch_ind("price").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    tbl.create_unique_index("by_price", &["price"])
        .await
        .unwrap();
    let decimal = InnerValue::Dec(Decimal::new(150, 2));
    let mut row = new_map();
    row.insert(price, decimal.clone());
    let row = InnerValue::Map(row);

    let id = tbl.insert(&row).await.unwrap();
    // The row reads back as text, and so it was indexed.
    let name = interner.get_ind("by_price").unwrap().id();
    let found = tbl
        .index_manager_ref()
        .lookup_by_unique_index(name, &[InnerValue::Str("1.50".into())])
        .await
        .unwrap();
    assert_eq!(found, Some(id));

    // The delete plans from the stored row: it must remove the same entry.
    tbl.delete(id).await.unwrap();
    tbl.insert(&row)
        .await
        .expect("no entry is left behind for the deleted row");
}
