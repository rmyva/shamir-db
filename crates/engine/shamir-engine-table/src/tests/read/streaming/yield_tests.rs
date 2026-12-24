//! A long read over a store that is always ready still gives its worker back
//! between batches and groups.

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    GroupBy, OrderBy, OrderDirection, OutputSlot, ReadQuery, SelectItem,
};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::read::planning::read_temporal::{order_timeline, TimelineRow};
use crate::support::test_seams::test_support::filter_field_target::{field_target, id_path};
use crate::TableManager;

const BATCHES: usize = 3;

/// The future's output and how often it gave its worker back.
async fn yields<F: Future>(future: F) -> (F::Output, usize) {
    let mut future = pin!(future);
    let mut pending = 0;
    let output = poll_fn(|cx| {
        let poll = future.as_mut().poll(cx);
        pending += usize::from(poll.is_pending());
        poll
    })
    .await;
    (output, pending)
}

#[tokio::test]
async fn scans_sorts_and_groups_yield_between_batches() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let k = interner.touch_ind("k").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    let rows = BATCHES * FULL_SCAN_BATCH;
    for i in 0..rows {
        let mut row = new_map();
        row.insert(k.clone(), InnerValue::Int(i as i64));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }

    let plain = ReadQuery::new("t");
    let mut ordered = ReadQuery::new("t");
    ordered.order_by = Some(OrderBy::asc(field_target(interner, "k")));
    let mut grouped = ReadQuery::new("t");
    grouped.select = Select {
        items: vec![SelectItem::CountAll {
            alias: OutputSlot(1),
        }],
        distinct: false,
    };
    grouped.group_by = Some(GroupBy {
        fields: vec![id_path(interner, "k")],
        having: None,
        output_slots: vec![OutputSlot(0)],
    });

    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    for query in [plain, ordered, grouped] {
        let (result, pending) = yields(tbl.read(&query, &ctx)).await;
        assert_eq!(result.unwrap().records.len(), rows);
        assert!(pending >= BATCHES, "{query:?} yielded {pending} times");
    }
}

// The one blocking thread is held, so the sort cannot finish while it is: a
// sort on the worker would.
#[test]
fn a_long_history_is_sorted_off_the_worker() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || held.recv());
        let versions = 2 * FULL_SCAN_BATCH as u64;
        let rows: Vec<TimelineRow> = (0..versions)
            .map(|v| (RecordId::new(), v, None, bytes::Bytes::new()))
            .collect();
        let mut sort = pin!(order_timeline(rows, OrderDirection::Desc));
        let pending = poll_fn(|cx| Poll::Ready(sort.as_mut().poll(cx).is_pending())).await;
        assert!(pending);
        release.send(()).unwrap();
        blocker.await.unwrap().unwrap();
        let sorted = sort.await.unwrap();
        assert!(sorted.iter().map(|row| row.1).eq((0..versions).rev()));
    });
}
