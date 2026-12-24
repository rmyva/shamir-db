//! A large ORDER BY, DISTINCT, GROUP BY and HAVING leave the worker free and
//! give the same answer.

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::task::Poll;

use shamir_query_types::filter::{Filter, FilterValue, ValueCompareOp};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OutputSlot, SelectItem};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use super::select_order_page::helpers::to_bytes_records;
use crate::query::filter::eval_context::FilterContext;
use crate::query::read::aggregate::AggregateScan;
use crate::query::read::exec::apply_distinct_qv_yielding;
use crate::query::read::order::apply_order_by_qv_yielding;
use crate::query::read::{apply_order_by_qv, GroupBy, OrderBy, Select};

/// More than one run of rows and of groups.
const MANY: i64 = 10_000;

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
async fn a_large_sort_yields_and_keeps_the_order() {
    let interner = Interner::new();
    let key = interner.touch_ind("n").unwrap().into_key();
    let order_by = OrderBy::asc(FieldTarget::Source(
        IdPath::new(vec![FieldId::new(key.id()).unwrap()]).unwrap(),
    ));
    // 7919 is prime to the row count, so every value appears once.
    let rows: Vec<QueryValue> = (0..10_000_i64)
        .map(|i| {
            let mut row = new_map();
            row.insert("n".to_string(), QueryValue::Int(i * 7919 % 10_000));
            QueryValue::Map(row)
        })
        .collect();
    let slots: TMap<u64, String> = new_map();

    let mut expected = rows.clone();
    apply_order_by_qv(&mut expected, &order_by, &interner, &slots);
    let mut sorted = rows;
    let (result, pending) = yields(apply_order_by_qv_yielding(
        &mut sorted,
        None,
        None,
        &order_by,
        &interner,
        None,
        &slots,
    ))
    .await;
    result.unwrap();
    assert_eq!(sorted, expected);
    assert!(pending >= 3, "yielded {pending} times");
}

/// Fails if `future` finishes within `polls` polls while the only blocking
/// thread is held, as work left on the worker does; else its output once the
/// thread is free.
fn waits_for_the_pool<F: Future>(polls: usize, future: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || held.recv());
        let mut future = pin!(future);
        for _ in 0..polls {
            let pending = poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx).is_pending())).await;
            assert!(pending, "finished while the blocking thread was held");
        }
        release.send(()).unwrap();
        blocker.await.unwrap().unwrap();
        future.await
    })
}

#[test]
fn a_large_distinct_runs_off_the_worker() {
    let rows: Vec<QueryValue> = (0..MANY).map(|i| QueryValue::Int(i % 100)).collect();
    let kept = waits_for_the_pool(1, apply_distinct_qv_yielding(rows));
    let expected: Vec<QueryValue> = (0..100).map(QueryValue::Int).collect();
    assert_eq!(kept.unwrap(), expected);
}

/// `GROUP BY n` with COUNT(*), over `MANY` distinct values in mixed order.
fn grouped_by_n(having: Option<Filter>, check: impl FnOnce(Vec<QueryValue>, usize)) {
    let interner = Interner::new();
    let n = interner.touch_ind("n").unwrap().into_key().id();
    let records: Vec<(RecordId, InnerValue)> = (0..MANY)
        .map(|i| {
            let mut row = new_map();
            row.insert(InternerKey::new(n), InnerValue::Int(i * 7919 % MANY));
            (RecordId::new(), InnerValue::Map(row))
        })
        .collect();
    let records = to_bytes_records(&records);
    let path = IdPath::new(vec![FieldId::new(n).unwrap()]).unwrap();
    let select = Select {
        items: vec![
            SelectItem::Field {
                path: FieldTarget::Source(path.clone()),
                alias: OutputSlot(0),
            },
            SelectItem::CountAll {
                alias: OutputSlot(1),
            },
        ],
        distinct: false,
    };
    let group_by = GroupBy {
        fields: vec![path],
        having,
        output_slots: vec![OutputSlot(0)],
    };
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);
    let mut scan = AggregateScan::new(&select, Some(&group_by), &interner, &ctx).unwrap();
    scan.push(&records).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (result, pending) = runtime.block_on(yields(scan.finish_yielding()));
    check(result.unwrap(), pending);
}

#[test]
fn the_group_keys_are_ordered_off_the_worker() {
    let interner = Interner::new();
    let n = interner.touch_ind("n").unwrap().into_key().id();
    let records: Vec<(RecordId, InnerValue)> = (0..2_000_i64)
        .map(|i| {
            let mut row = new_map();
            row.insert(InternerKey::new(n), InnerValue::Int(i * 7919 % 2_000));
            (RecordId::new(), InnerValue::Map(row))
        })
        .collect();
    let records = to_bytes_records(&records);
    let select = Select {
        items: vec![SelectItem::CountAll {
            alias: OutputSlot(1),
        }],
        distinct: false,
    };
    let group_by = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(n).unwrap()]).unwrap()],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);
    let mut scan = AggregateScan::new(&select, Some(&group_by), &interner, &ctx).unwrap();
    scan.push(&records).unwrap();
    // One run of groups ends in a yield, so a sort on the worker is done by
    // the third poll.
    let result = waits_for_the_pool(8, scan.finish_yielding());
    assert_eq!(result.unwrap().len(), 2_000);
}

// Red without the yields of HAVING: only finishing the groups gives way.
#[test]
fn having_over_many_groups_yields_and_keeps_the_answer() {
    let above = Filter::ValueCompare {
        left: FilterValue::FieldRef {
            path: FieldTarget::Output(OutputSlot(0)),
        },
        cmp: ValueCompareOp::Gte,
        right: FilterValue::Int(MANY / 2),
    };
    let mut plain = 0;
    grouped_by_n(None, |rows, pending| {
        assert_eq!(rows.len(), MANY as usize);
        plain = pending;
    });
    grouped_by_n(Some(above), |rows, pending| {
        assert_eq!(rows.len(), MANY as usize / 2);
        assert_eq!(rows[0]["n"], MANY / 2);
        // The sort of the keys may or may not be waited for.
        assert!(pending >= plain + 9, "{pending} yields against {plain}");
    });
}
