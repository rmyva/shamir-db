use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;

use super::super::{SortedIndexDefinition, SortedIndexManager};

/// `Clone` shares ONE `Arc<ArcSwap<...>>` cell: a `register` through any
/// handle — original or clone — is observed by every other handle, because
/// the write publishes a new snapshot into the shared cell. This pins the
/// read-after-write desync (a per-clone cell dropped DDL-registered indexes
/// from later read clones) the `Arc` sharing exists to prevent.
#[tokio::test]
async fn clone_shares_the_cell_register_via_one_reaches_the_other() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let first = SortedIndexManager::new(Arc::clone(&store)).await.unwrap();
    assert!(
        !first.has_indexes(),
        "a fresh manager must start with no definitions"
    );
    let cloned = first.clone();
    let def = SortedIndexDefinition::new(42, vec![1, 2, 3]);
    first
        .register(def)
        .await
        .expect("register via the original");
    for manager in [&first, &cloned] {
        assert!(
            manager.has_indexes(),
            "a register via one handle must be visible to its clone"
        );
        assert!(manager.find_by_name_interned(42).is_some());
    }
    let def_again = SortedIndexDefinition::new(43, vec![4]);
    cloned
        .register(def_again)
        .await
        .expect("register via the clone");
    assert!(
        first.find_by_name_interned(43).is_some(),
        "a register via the clone must be visible to the original"
    );
}
