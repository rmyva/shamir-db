use std::sync::Arc;

use loom::thread;

use super::ByteBudget;

/// Two reservations race for one byte of room: never both, and everything is
/// returned. The wake-up of a parked `acquire` is tokio's and is not modelled.
#[test]
fn loom_model_reservations_stay_under_cap() {
    loom::model(|| {
        let budget = ByteBudget::new(Some(3));
        let other = budget.clone();
        let second = thread::spawn(move || {
            let guard = other.try_cas(2, 3, None);
            assert!(other.used() <= 3);
            drop(guard);
        });
        let guard = budget.try_cas(2, 3, None);
        assert!(budget.used() <= 3);
        drop(guard);
        second.join().unwrap();

        assert_eq!(budget.used(), 0);
    });
}

/// A narrowed reservation gives back its difference exactly once.
#[test]
fn loom_model_shrink_releases_once() {
    loom::model(|| {
        let budget = ByteBudget::new(Some(4));
        let other = budget.clone();
        let second = thread::spawn(move || drop(other.try_cas(1, 4, None)));
        if let Some(mut guard) = budget.try_cas(3, 4, None) {
            guard.shrink_to(1);
        }
        second.join().unwrap();

        assert_eq!(budget.used(), 0);
    });
}

/// Two holders grow into room that fits only one of them: one is refused, the
/// cap holds, and both give everything back.
#[test]
fn loom_model_growth_of_two_holders_stays_under_cap() {
    loom::model(|| {
        let budget = ByteBudget::new(Some(4));
        let first = budget.try_cas(1, 4, None).expect("room for the first base");
        let second = budget
            .try_cas(1, 4, None)
            .expect("room for the second base");
        let first_growth = budget.growth(&first, 8, true).expect("bounded");
        let second_growth = budget.growth(&second, 8, true).expect("bounded");

        let other = thread::spawn(move || (second_growth.cover(3), second_growth));
        let first_covered = first_growth.cover(3);
        let (second_covered, second_growth) = other.join().unwrap();

        assert!(first_covered != second_covered);
        assert_eq!(budget.used(), 4);
        drop((first_growth, second_growth, first, second));
        assert_eq!(budget.used(), 0);
    });
}

/// A reservation takes over its growth while the batch still covers more: every
/// byte is released exactly once.
#[test]
fn loom_model_absorb_racing_cover_releases_once() {
    loom::model(|| {
        let budget = ByteBudget::new(Some(8));
        let mut base = budget.try_cas(1, 8, None).expect("room for the base");
        let growth = budget.growth(&base, 8, false).expect("bounded");
        assert!(growth.cover(2));

        let other = Arc::clone(&growth);
        let second = thread::spawn(move || assert!(other.cover(3)));
        base.absorb(&growth);
        second.join().unwrap();

        drop(growth);
        assert_eq!(budget.used(), base.bytes_reserved());
        drop(base);
        assert_eq!(budget.used(), 0);
    });
}

/// Two same-share contenders race for one reply-budget share: exactly one
/// wins (3 + 3 exceeds the share of 4, while 6 still fits the cap of 8);
/// both guards are retained through the join and everything is returned.
#[test]
fn loom_model_keyed_contenders_elect_one_share_winner() {
    loom::model(|| {
        let budget = ByteBudget::new(Some(8));
        let session = [7u8; 32];
        let other = budget.clone();
        let first = thread::spawn(move || other.try_cas(3, 8, Some(session)));
        let second = budget.try_cas(3, 8, Some(session));
        let first = first.join().unwrap();

        // Exactly one contender won the session's share: two reservations of
        // 3 bytes each (6) exceed the share of 4, while both together still
        // fit the cap of 8 — so the loser refused on the share, not the cap.
        let winners = usize::from(first.is_some()) + usize::from(second.is_some());
        assert_eq!(winners, 1);
        assert_eq!(budget.used(), 3);

        // Both guards retained through the join; release afterwards.
        drop(first);
        drop(second);
        assert_eq!(budget.used(), 0);
    });
}
