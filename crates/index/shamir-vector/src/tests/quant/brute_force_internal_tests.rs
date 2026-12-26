use super::{apply_op, BruteForceAdapter, BruteWork, HeapEntry, WriteOp, CHUNK_LEN};
use crate::adapter::{SearchOpts, VectorAdapter, VectorError};
use shamir_index_core::kind::VectorMetric;
use shamir_types::types::record_id::RecordId;
use std::collections::BinaryHeap;
use std::sync::{Arc, Mutex};

fn rid(n: usize) -> RecordId {
    let mut bytes = [0; 16];
    bytes[8..].copy_from_slice(&(n as u64).to_be_bytes());
    RecordId(bytes)
}

#[test]
fn push_topk_orders_nan_and_signed_zero_by_total_cmp() {
    for (first, second) in [(f32::NAN, 1.0), (0.0, -0.0)] {
        let mut heap = std::collections::BinaryHeap::new();
        super::push_topk(&mut heap, 1, rid(1), first);
        super::push_topk(&mut heap, 1, rid(2), second);
        assert_eq!(heap.pop().unwrap().rid, rid(2));
    }
}

#[test]
fn push_topk_multi_element_heap_keeps_total_order() {
    let mut heap = BinaryHeap::new();
    super::push_topk(&mut heap, 3, rid(1), 1.0);
    super::push_topk(&mut heap, 3, rid(4), f32::NAN);
    assert_eq!(heap.peek().unwrap().rid, rid(4));
    assert_eq!(heap.len(), 2);
    super::push_topk(&mut heap, 3, rid(2), -0.0);
    super::push_topk(&mut heap, 3, rid(3), 0.0);
    assert_eq!(heap.peek().unwrap().rid, rid(1));
    assert_eq!(heap.len(), 3);
    super::push_topk(&mut heap, 3, rid(6), 0.5);
    assert_eq!(heap.peek().unwrap().rid, rid(6));
    assert_eq!(heap.len(), 3);
    for expected in [6, 3, 2] {
        assert_eq!(heap.pop().unwrap().rid, rid(expected));
    }
}

#[test]
fn heap_entry_cmp_and_equality_are_coherent() {
    let entry = |n: usize, dist: f32| HeapEntry { rid: rid(n), dist };
    let nan = entry(1, f32::NAN);
    let one = entry(1, 1.0);
    let minus_zero = entry(2, -0.0);
    let plus_zero = entry(3, 0.0);
    assert_eq!(nan.cmp(&one), std::cmp::Ordering::Greater);
    assert_eq!(minus_zero.cmp(&plus_zero), std::cmp::Ordering::Less);
    assert_eq!(minus_zero.cmp(&minus_zero), std::cmp::Ordering::Equal);
    assert!(
        nan == entry(9, f32::NAN),
        "NaN entry equals itself via total_cmp"
    );
    assert!(minus_zero != plus_zero);
    assert!(minus_zero == entry(9, -0.0), "equal dist equal entry");
    assert!(nan != one);
    assert_eq!(one.cmp(&nan), std::cmp::Ordering::Less);
}

#[tokio::test(flavor = "current_thread")]
async fn search_refuses_nonfinite_and_misshapen_queries_and_answers_staged_exactly() {
    let adapter = BruteForceAdapter::new(2, VectorMetric::L2);
    // A valid query at k = 0 answers empty without touching the index.
    let empty = adapter
        .search(&[1.0, 0.0], 0, SearchOpts::default(), None)
        .await
        .unwrap();
    assert!(empty.is_empty());
    // NaN / ±infinity queries are refused at k = 0 and k = 1 alike: the
    // validation runs before the k shortcut.
    for bad in [
        vec![f32::NAN, 0.0],
        vec![f32::INFINITY, 0.0],
        vec![f32::NEG_INFINITY, 0.0],
    ] {
        for k in [0, 1] {
            let result = adapter.search(&bad, k, SearchOpts::default(), None).await;
            assert!(
                matches!(result, Err(VectorError::NonFiniteQuery)),
                "non-finite query must be a validation error: {result:?}"
            );
        }
    }
    // Dimension errors: empty and too long.
    let result = adapter.search(&[], 1, SearchOpts::default(), None).await;
    assert!(matches!(
        result,
        Err(VectorError::DimMismatch {
            expected: 2,
            got: 0
        })
    ));
    let result = adapter
        .search(&[1.0, 0.0, 1.0], 1, SearchOpts::default(), None)
        .await;
    assert!(matches!(
        result,
        Err(VectorError::DimMismatch {
            expected: 2,
            got: 3
        })
    ));
    // Valid staged neighbour: exact scoring over the caller's own rows.
    let staged = [(rid(7), vec![0.9, 0.1]), (rid(8), vec![0.0, 1.0])];
    let top = adapter
        .search(&[1.0, 0.0], 1, SearchOpts::default(), Some(&staged))
        .await
        .unwrap();
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].0, rid(7), "known staged id is the nearest");
    assert!(
        (top[0].1 - 0.02_f32.sqrt()).abs() < 1e-5,
        "l2 distance {}",
        top[0].1
    );
    adapter.shutdown().await;
}

#[test]
fn publications_share_untouched_chunks_and_keep_old_snapshots() {
    let mut work = BruteWork::default();
    for i in 0..(CHUNK_LEN * 3) {
        apply_op(&mut work, WriteOp::Upsert(rid(i), vec![i as f32]));
    }
    let old = work.snap.clone();
    apply_op(&mut work, WriteOp::Upsert(rid(2), vec![999.0]));
    let updated = work.snap.clone();
    assert!(!Arc::ptr_eq(&old.chunks[0], &updated.chunks[0]));
    assert!(Arc::ptr_eq(&old.chunks[1], &updated.chunks[1]));
    assert!(Arc::ptr_eq(&old.chunks[2], &updated.chunks[2]));
    assert_eq!(old.chunks[0][2].vector, vec![2.0]);
    assert_eq!(updated.chunks[0][2].vector, vec![999.0]);

    apply_op(&mut work, WriteOp::Delete(rid(2)));
    assert!(Arc::ptr_eq(&updated.chunks[1], &work.snap.chunks[1]));
    assert_eq!(work.snap.len, CHUNK_LEN * 3 - 1);
    let moved = rid(CHUNK_LEN * 3 - 1);
    assert_eq!(work.snap.chunks[0][2].rid, moved);
    apply_op(&mut work, WriteOp::Upsert(moved, vec![42.0]));
    assert_eq!(work.snap.chunks[0][2].vector, vec![42.0]);
    apply_op(&mut work, WriteOp::Delete(moved));
    apply_op(&mut work, WriteOp::Upsert(rid(2), vec![7.0]));
    assert_eq!(work.snap.len, CHUNK_LEN * 3 - 1);
    assert_eq!(work.index.get(&rid(2)), Some(&(CHUNK_LEN * 3 - 2)));
    assert_eq!(updated.chunks[0][2].vector, vec![999.0]);
}

#[tokio::test(flavor = "current_thread")]
async fn search_worker_does_not_block_runtime_and_preserves_staged_behavior() {
    let mut adapter = BruteForceAdapter::new(1, VectorMetric::L2);
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
    // Test-only handshake; each mutex is accessed once, with no await under guard.
    let started = Mutex::new(Some(started_tx));
    let release = Mutex::new(release_rx);
    adapter.worker_hook = Some(Arc::new(move || {
        if let Some(tx) = started.lock().unwrap().take() {
            let _ = tx.send(()); // The test may have already abandoned the receiver.
        }
        release.lock().unwrap().recv().unwrap();
    }));
    let staged = [(rid(1), vec![2.0]), (rid(1), vec![1.0])];
    let search = adapter.search(&[0.0], 2, SearchOpts::default(), Some(&staged));
    let progress = async {
        started_rx.await.unwrap();
        release_tx.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(search, progress);
    let result = result.unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].0, rid(1));
    assert!((result[0].1 - 1.0).abs() < 1e-6);
    assert!((result[1].1 - 2.0).abs() < 1e-6);
    adapter.worker_hook = None;
    let bad = [(rid(2), vec![1.0, 2.0])];
    assert!(matches!(
        adapter
            .search(&[0.0], 1, SearchOpts::default(), Some(&bad))
            .await,
        Err(VectorError::DimMismatch {
            expected: 1,
            got: 2
        })
    ));
    adapter.shutdown().await;
}
