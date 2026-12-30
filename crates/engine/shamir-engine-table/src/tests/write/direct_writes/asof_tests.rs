//! #2822 — an `AS OF` keyset page over the sorted index and a full scan at the
//! same version agree while a direct write stands between its two halves.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::{QueryRecord, QueryResult};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{At, OrderBy, OutputSlot, Pagination, ReadQuery, Temporal};
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use super::support::ScoreTable;
use crate::support::test_seams::test_support::filter_field_target::field_target;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Insert,
    Set,
    Delete,
}

fn score_of(record: &QueryRecord) -> Option<i64> {
    match record {
        QueryRecord::Projection(slots, _) => match slots.get(&OutputSlot(0)) {
            Some(DVal::Int(score)) => Some(*score),
            _ => None,
        },
        QueryRecord::Inserted(row) => row.fields.get("score").and_then(QueryValue::as_i64),
        QueryRecord::Direct(value) => value.get("score").and_then(QueryValue::as_i64),
        _ => None,
    }
}

fn index_used(result: &QueryResult) -> &str {
    result
        .stats
        .as_ref()
        .and_then(|stats| stats.index_used.as_deref())
        .unwrap_or("<none>")
}

/// The scores as of `version` in ascending order, read as a keyset page and
/// compared with the full scan; and the path the page took.
async fn page_as_of(scores: &ScoreTable, version: u64) -> (Vec<i64>, String) {
    let interner = scores.table.interner().get().await.unwrap();
    let refs = new_map();
    let context = FilterContext::new(interner, &refs);
    let query = || {
        let mut query = ReadQuery::new("t")
            .select(Select::fields([field_target(interner, "score")]))
            .order_by(OrderBy::asc(field_target(interner, "score")));
        query.temporal = Temporal::AsOf {
            at: At::Version(version),
        };
        query
    };
    let page = query().pagination(Pagination::after_with_id(
        vec![DVal::Int(i64::MIN)],
        Some(10),
        None,
    ));
    let page = scores.table.read(&page, &context).await.unwrap();
    let scan = scores
        .table
        .read(&query().limit(10), &context)
        .await
        .unwrap();
    let of =
        |result: &QueryResult| -> Vec<i64> { result.records.iter().filter_map(score_of).collect() };
    assert_eq!(of(&page), of(&scan), "keyset page and full scan disagree");
    (of(&page), index_used(&page).to_owned())
}

/// A reader pins what is published at that moment. In the old order the version
/// came before the postings: the pin below named the new version, the page
/// lacked an inserted row and showed an updated one at its old position.
///
/// The seek path is asked for only for the insert. Set and delete touch a row
/// of the page, whose cell is ahead of the pin: the seek answers through the
/// full scan then, which is right.
#[tokio::test]
async fn an_as_of_page_matches_the_full_scan_around_a_direct_write() {
    for kind in [Kind::Insert, Kind::Set, Kind::Delete] {
        let scores = ScoreTable::new(Arc::new(InMemoryStore::new())).await;
        for score in [10, 20, 40, 50] {
            scores.insert(score).await;
        }
        let row = scores.insert(30).await;
        let old = [10, 20, 30, 40, 50];
        let before = scores.gate.last_committed();
        // The first page may have to prove the index complete with the writers
        // held out, so it cannot wait for the parked one.
        let (page, path) = page_as_of(&scores, before).await;
        assert_eq!(page, old);
        assert!(path.ends_with("_asof_keyset"), "{path}");

        let hook = scores.pause_next_write();
        let table = scores.table.clone();
        let (new_row, moved) = (scores.row(25), scores.row(45));
        let write = tokio::spawn(async move {
            match kind {
                Kind::Insert => table.insert(&new_row).await.map(drop),
                Kind::Set => table.set(row, &moved).await.map(drop),
                Kind::Delete => table.delete(row).await.map(drop),
            }
        });
        hook.wait_until_parked().await;
        let pinned = scores.gate.last_committed();
        let (page, path) = page_as_of(&scores, pinned).await;
        assert_eq!(page, old, "{kind:?}: half a write is visible");
        if kind == Kind::Insert {
            assert!(path.ends_with("_asof_keyset"), "{path}");
        }

        hook.release();
        write.await.unwrap().unwrap();
        scores.table.set_direct_write_postings_pause_hook(None);
        let after = scores.gate.last_committed();
        assert!(after > pinned);
        let expected: &[i64] = match kind {
            Kind::Insert => &[10, 20, 25, 30, 40, 50],
            Kind::Set => &[10, 20, 40, 45, 50],
            Kind::Delete => &[10, 20, 40, 50],
        };
        assert_eq!(page_as_of(&scores, after).await.0, expected, "{kind:?}");
        assert_eq!(page_as_of(&scores, pinned).await.0, old, "{kind:?}");
    }
}
