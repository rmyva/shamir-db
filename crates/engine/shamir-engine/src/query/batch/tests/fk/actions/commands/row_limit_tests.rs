use shamir_query_types::admin::FkAction;
use shamir_query_types::TableRef;
use shamir_tx::{IsolationLevel, TxContext, TxId};

use super::support::{fields, Key, Tables};
use crate::query::batch::fk_actions::plan_cascade;
use crate::query::batch::fk_on_update::plan_fk_on_update;

/// The rows of the command fit the limit, the child rows of the action do not.
#[tokio::test]
async fn the_rows_of_an_action_count_toward_the_limit() {
    let key = Key {
        child: "b",
        field: "k",
        parent: "a",
        key: "k",
        on_delete: FkAction::Cascade,
        on_update: FkAction::Cascade,
    };
    let tables = Tables::new(&["a", "b"], &[key]).await;
    for table in ["a", "b"] {
        tables.seed(table, &[("id", 1), ("k", 1)]).await;
    }
    let parent = tables.resolver.db.get_table("default", "a").await.unwrap();
    let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
    let refs = shamir_types::types::common::new_map();
    let view = parent.info_store_read_view();
    let ctx = view.filter_context(&refs).await.unwrap();
    let rows = parent.select_rows_for_write(None, &ctx, &tx).await.unwrap();
    tx.set_staged_limit(rows[0].1.len());

    let table = TableRef::with_repo("default", "a");
    let resolver = &tables.resolver;
    let deleted = plan_cascade(resolver, &table, &rows, "x", &tx).await;
    assert_eq!(deleted.err().unwrap().code(), Some("tx_too_large"));

    let set = fields(&[("k", 7)]).build(tables.scope.as_ref()).unwrap();
    let updated = plan_fk_on_update(resolver, &table, &set, &rows, "x", &tx).await;
    assert_eq!(updated.err().unwrap().code(), Some("tx_too_large"));
    assert!(tx.write_set.is_empty());
}
