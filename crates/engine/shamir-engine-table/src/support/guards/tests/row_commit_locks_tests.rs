//! Deterministic tests of stripe laziness, reuse and ordering in
//! [`RowCommitLocks`]: which stripes a commit touches, and the one order
//! every commit takes them in.

use std::sync::Arc;

use crate::support::guards::row_commit_locks::{stripe_of, RowCommitLocks};

/// Two rows that never share a stripe, deterministic under `THasher`.
fn distinct_rows() -> [Vec<u8>; 2] {
    let mut first: Option<(usize, Vec<u8>)> = None;
    for n in 0..10_000u32 {
        let row = n.to_be_bytes().to_vec();
        let stripe = stripe_of(&row);
        match first {
            None => first = Some((stripe, row)),
            Some((seen, ref got)) if stripe != seen => return [got.clone(), row],
            _ => {}
        }
    }
    unreachable!("1024 stripes are exhausted long before 10000 rows");
}

/// Rows sorted by ascending stripe, whatever the input order was.
fn by_stripe(mut rows: [Vec<u8>; 2]) -> [Vec<u8>; 2] {
    rows.sort_by_key(|row| stripe_of(row));
    rows
}

#[test]
fn first_touch_of_one_row_creates_only_its_stripe() {
    let locks = RowCommitLocks::default();
    let [a, b] = distinct_rows();

    assert_eq!(locks.created_stripes(), 0);
    let _ = locks.of_rows([a.as_slice()].into_iter());
    assert_eq!(
        locks.created_stripes(),
        1,
        "one row must not create the other 1023 stripes"
    );

    let _ = locks.of_rows([a.as_slice(), b.as_slice()].into_iter());
    assert_eq!(locks.created_stripes(), 2, "the second row adds one stripe");

    // Repeated commits create nothing further, even when a row repeats.
    let _ = locks.of_rows([a.as_slice(), a.as_slice()].into_iter());
    assert_eq!(locks.created_stripes(), 2);
}

#[test]
fn stripes_are_handed_out_in_ascending_order_and_reused() {
    let locks = RowCommitLocks::default();
    let [a, b] = distinct_rows();
    let ordered = by_stripe([a.clone(), b.clone()]);
    let rows = [a.as_slice(), b.as_slice()];
    let reversed = [b.as_slice(), a.as_slice()];

    // The stripe each row falls into, ascending.
    let per_row: Vec<_> = ordered
        .iter()
        .map(|row| {
            (
                stripe_of(row),
                locks.of_rows([row.as_slice()].into_iter()).remove(0),
            )
        })
        .collect();
    let expected: Vec<usize> = per_row.iter().map(|(stripe, _)| *stripe).collect();

    let first = locks.of_rows(rows.into_iter());
    let again = locks.of_rows(reversed.into_iter());
    assert_eq!(
        first.len(),
        2,
        "the rows are prepared to fall into different stripes"
    );
    for (taken, retaken) in first.iter().zip(&again) {
        assert!(
            Arc::ptr_eq(taken, retaken),
            "every commit must take the same stripe object"
        );
    }

    let taken: Vec<usize> = first
        .iter()
        .map(|lock| {
            per_row
                .iter()
                .find(|(_, stripe)| Arc::ptr_eq(lock, stripe))
                .map(|(stripe, _)| *stripe)
                .unwrap()
        })
        .collect();
    assert_eq!(
        taken, expected,
        "locks come in ascending stripe order whatever the row order"
    );
}

/// A direct write and a commit of the same row must meet at one lock.
#[test]
fn the_lock_of_one_row_is_the_one_a_commit_takes() {
    let locks = RowCommitLocks::default();
    for row in distinct_rows() {
        let single = Arc::clone(locks.of_row(&row));
        let of_commit = locks.of_rows([row.as_slice()].into_iter());
        assert_eq!(of_commit.len(), 1);
        assert!(Arc::ptr_eq(&single, &of_commit[0]));
    }
    assert_eq!(locks.created_stripes(), 2, "a row creates only its stripe");
}

#[test]
fn borrowed_stripes_are_the_same_locks_of_rows_returns() {
    let locks = RowCommitLocks::default();
    let [a, b] = distinct_rows();
    let rows = [a.as_slice(), b.as_slice()];

    let borrowed = locks.of_rows_borrowed(rows.into_iter());
    assert!(
        borrowed.iter().all(|lock| Arc::strong_count(lock) == 1),
        "a borrowed stripe must be held only by the lock table itself"
    );
    let owned = locks.of_rows(rows.into_iter());
    assert_eq!(borrowed.len(), owned.len());
    for (borrowed, owned) in borrowed.iter().zip(&owned) {
        assert!(
            Arc::ptr_eq(borrowed, owned),
            "the borrowed path must alias the owned path's stripes"
        );
    }
}
