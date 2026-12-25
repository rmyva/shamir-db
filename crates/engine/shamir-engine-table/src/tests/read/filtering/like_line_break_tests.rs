//! `like` across a line break, answered through a sorted index.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::ReadQuery;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;

// Red before: the index found the row and the recheck of the pattern dropped it.
#[tokio::test]
async fn like_through_a_sorted_index_matches_across_a_line_break() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let note = interner.touch_ind("note").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    for text in ["line1\nfoo bar", "other"] {
        let mut row = new_map();
        row.insert(note.clone(), InnerValue::Str(text.into()));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    tbl.create_sorted_index("by_note", &["note"]).await.unwrap();

    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    for pattern in ["line1%", "line1_foo%", "line1\n%bar"] {
        let query = ReadQuery::new("t").filter(Filter::Like {
            field: field_target(interner, "note"),
            pattern: pattern.into(),
        });
        let result = tbl.read(&query, &ctx).await.unwrap();
        assert_eq!(result.records.len(), 1, "{pattern:?}");
        assert!(result.stats.unwrap().index_used.is_some(), "{pattern:?}");
    }
}
