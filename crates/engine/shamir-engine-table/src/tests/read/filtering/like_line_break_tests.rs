//! `like` across a line break, answered through a sorted index.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::filter::{Filter, FilterValue};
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

// Indexed `ILIKE` goes through the AND range plan
// (`try_plan_and_range_index_scan`): the sorted range bounds drive the
// scan, the case-insensitive pattern stays as the residual recheck.
#[tokio::test]
async fn ilike_residual_through_an_and_sorted_range_matches_across_a_line_break() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let note = interner.touch_ind("note").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    for text in ["line1\nfoo bar", "line2\nquux", "other"] {
        let mut row = new_map();
        row.insert(note.clone(), InnerValue::Str(text.into()));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    tbl.create_sorted_index("by_note", &["note"]).await.unwrap();

    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    // Mixed case with `%` and `_`: `_` may stand for the line break, `%`
    // for the rest; both match case-insensitively. The in-range decoy
    // `line2\nquux` must stay out.
    for pattern in ["LINE1\n%BAR", "LiNe1_fOo BaR", "%FOO%"] {
        let query = ReadQuery::new("t").filter(Filter::And {
            filters: vec![
                Filter::Gte {
                    field: field_target(interner, "note"),
                    value: FilterValue::String("line".into()),
                },
                Filter::Lte {
                    field: field_target(interner, "note"),
                    value: FilterValue::String("linez".into()),
                },
                Filter::ILike {
                    field: field_target(interner, "note"),
                    pattern: pattern.into(),
                },
            ],
        });
        let result = tbl.read(&query, &ctx).await.unwrap();
        assert_eq!(result.records.len(), 1, "{pattern:?}");
        // Sorted-path proof: the label names the sorted index and the scan
        // touched no more records than the index holds.
        let stats = result.stats.expect("stats present");
        let label = stats.index_used.as_deref().unwrap_or("");
        assert!(label.starts_with("sorted_idx_"), "{label:?} {pattern:?}");
        assert!(stats.records_scanned <= 2, "{pattern:?}");
    }
}

// Neighbouring path that must not change: a user's regex is a regex — no
// LIKE wildcards, and `.` does not cross a line break unless the pattern
// asks for it.
#[tokio::test]
async fn regex_controls_are_unchanged_across_a_line_break() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let note = interner.touch_ind("note").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    let mut row = new_map();
    row.insert(note.clone(), InnerValue::Str("line1\nfoo bar".into()));
    tbl.insert(&InnerValue::Map(row)).await.unwrap();

    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    for (pattern, expected) in [
        ("^line1.foo bar$", 0),
        ("(?s)^line1.foo bar$", 1),
        ("line1%bar", 0),
    ] {
        let query = ReadQuery::new("t").filter(Filter::Regex {
            field: field_target(interner, "note"),
            pattern: pattern.into(),
        });
        let result = tbl.read(&query, &ctx).await.unwrap();
        assert_eq!(result.records.len(), expected, "{pattern:?}");
    }
}
