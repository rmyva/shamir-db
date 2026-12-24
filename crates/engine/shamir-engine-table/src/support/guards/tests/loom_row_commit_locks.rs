// Loom model of the order `RowCommitLocks::of_rows` hands out its locks in.
//
// tokio's mutex is not instrumented by loom: the model takes the production
// locks with `try_lock_owned` and yields, and the loom atomics around each
// acquisition are the points where the commits interleave. Two commits that
// took shared rows in different orders would spin until loom runs out of
// branches.
use crate::support::guards::row_commit_locks::RowCommitLocks;
use loom::sync::atomic::{AtomicUsize, Ordering};
use loom::sync::Arc;
use loom::thread;
use tokio::sync::OwnedMutexGuard;

const X: &[u8] = b"row-x";
const Y: &[u8] = b"row-y";

struct Model {
    locks: RowCommitLocks,
    holders: AtomicUsize,
}

fn commit(model: &Model, rows: [&[u8]; 2]) {
    let wanted = model.locks.of_rows(rows.into_iter());
    assert_eq!(wanted.len(), 2, "the rows must not share a stripe");
    let held: Vec<OwnedMutexGuard<()>> = wanted
        .iter()
        .map(|lock| loop {
            model.holders.load(Ordering::SeqCst);
            if let Ok(guard) = std::sync::Arc::clone(lock).try_lock_owned() {
                break guard;
            }
            thread::yield_now();
        })
        .collect();
    assert_eq!(
        model.holders.fetch_add(1, Ordering::SeqCst),
        0,
        "two commits of one row ran together"
    );
    model.holders.fetch_sub(1, Ordering::SeqCst);
    drop(held);
}

#[test]
fn loom_model_commits_of_the_same_rows_exclude_and_finish() {
    loom::model(|| {
        let model = Arc::new(Model {
            locks: RowCommitLocks::default(),
            holders: AtomicUsize::new(0),
        });
        let other = Arc::clone(&model);
        let second = thread::spawn(move || commit(&other, [Y, X]));
        commit(&model, [X, Y]);
        second.join().unwrap();
    });
}
