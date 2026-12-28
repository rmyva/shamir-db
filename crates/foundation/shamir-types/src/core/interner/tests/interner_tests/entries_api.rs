//! Entry-listing API and lookup-miss tests.

use crate::core::interner::{Interner, InternerError, InternerKey};

#[test]
fn dictionary_snapshot_is_single_view_sparse_and_contiguous() {
    let interner = Interner::new();
    interner.touch_with_id("high", 3).unwrap();
    let snapshot = interner.dictionary_snapshot(0).unwrap();
    assert_eq!(snapshot.watermark, 0);
    assert_eq!(snapshot.entries.len(), 1);
    assert_eq!(snapshot.entries[0].0.id(), 3);
    assert!(interner.dictionary_snapshot(1).is_err());

    interner.touch_with_id("one", 1).unwrap();
    let snapshot = interner.dictionary_snapshot(0).unwrap();
    assert_eq!(snapshot.watermark, 1);
    assert_eq!(
        snapshot
            .entries
            .iter()
            .map(|(key, _)| key.id())
            .collect::<Vec<_>>(),
        [1, 3]
    );
    let refresh = interner.dictionary_snapshot(1).unwrap();
    assert_eq!(refresh.watermark, 1);
    assert_eq!(
        refresh
            .entries
            .iter()
            .map(|(key, _)| key.id())
            .collect::<Vec<_>>(),
        [3]
    );
    assert!(interner.dictionary_snapshot(2).is_err());
}

#[test]
fn dictionary_snapshot_within_budget_exact_and_overflow() {
    let interner = Interner::new();
    interner.touch_ind("alpha").unwrap();
    interner.touch_ind("beta").unwrap();
    let baseline = interner.dictionary_snapshot(0).unwrap();
    let entry_bytes = |id: u64, name: &str| id as usize + name.len();
    let fixed_bytes = |watermark: u64, count: usize| watermark as usize + count * 2;
    let total = baseline
        .entries
        .iter()
        .map(|(key, name)| entry_bytes(key.id(), name.as_str()))
        .sum::<usize>()
        + fixed_bytes(baseline.watermark, baseline.entries.len());

    let exact = interner
        .dictionary_snapshot_within(0, total, entry_bytes, fixed_bytes)
        .unwrap();
    assert_eq!(exact, (Some(baseline.clone()), 2));
    let tight = interner
        .dictionary_snapshot_within(0, total - 1, entry_bytes, fixed_bytes)
        .unwrap();
    assert_eq!(tight, (None, 2));

    // `since` filters entries and the budget counts only those above it.
    let since_total = entry_bytes(2, "beta") + fixed_bytes(2, 1);
    let filtered = interner
        .dictionary_snapshot_within(1, since_total, entry_bytes, fixed_bytes)
        .unwrap();
    let snapshot = filtered.0.expect("exact since budget fits");
    assert_eq!(filtered.1, 2);
    assert_eq!(
        snapshot
            .entries
            .iter()
            .map(|(key, _)| key.id())
            .collect::<Vec<_>>(),
        [2]
    );
    assert_eq!(
        interner
            .dictionary_snapshot_within(1, since_total - 1, entry_bytes, fixed_bytes)
            .unwrap(),
        (None, 2)
    );
    assert_eq!(
        interner.dictionary_snapshot_within(3, total, entry_bytes, fixed_bytes),
        Err(InternerError::IdCollision { id: 3 })
    );
}

/// #2694 — an empty delta must not copy the whole dictionary: filtering
/// happens before each owned `UserKey` is built, so `since = watermark`
/// yields an empty entry list that never allocated, and `since = N-1`
/// copies only the one remaining name.
#[test]
fn dictionary_snapshot_empty_delta_copies_no_names() {
    let interner = Interner::new();
    interner.touch_with_id("one", 1).unwrap();
    interner.touch_with_id("two", 2).unwrap();
    interner.touch_with_id("three", 3).unwrap();

    let empty = interner.dictionary_snapshot(3).unwrap();
    assert_eq!(empty.watermark, 3);
    assert!(empty.entries.is_empty());
    // The pre-fix code copied all three names and only then retained;
    // an unallocated Vec proves no spelling was ever cloned.
    assert_eq!(empty.entries.capacity(), 0);

    let tail = interner.dictionary_snapshot(2).unwrap();
    assert_eq!(tail.watermark, 3);
    assert_eq!(
        tail.entries
            .iter()
            .map(|(key, name)| (key.id(), name.as_str().to_owned()))
            .collect::<Vec<_>>(),
        [(3, "three".to_owned())]
    );

    // Gaps past the watermark are still detected (cursor ahead is refused).
    assert!(matches!(
        interner.dictionary_snapshot(4),
        Err(InternerError::IdCollision { id: 4 })
    ));
}

#[test]
fn require_issued_id_refuses_never_issued_and_gap_ids() {
    let interner = Interner::new();
    assert!(matches!(
        interner.require_issued_id(1),
        Err(crate::core::interner::InternerError::IdNotIssued { id: 1 })
    ));

    interner.touch_with_id("issued", 3).unwrap();
    assert_eq!(interner.require_issued_id(3).unwrap().as_str(), "issued");
    assert!(matches!(
        interner.require_issued_id(2),
        Err(crate::core::interner::InternerError::IdNotIssued { id: 2 })
    ));
}

#[test]
fn test_with_state_empty() {
    let interner = Interner::with_state(vec![]).unwrap();
    assert!(interner.is_empty());
    assert_eq!(interner.len(), 0);
}

#[test]
fn max_published_id_does_not_materialize_entries() {
    let interner = Interner::new();
    interner.touch_with_id("sparse", 100).unwrap();
    assert_eq!(interner.all_entries_call_count(), 0);
    assert_eq!(interner.max_published_id(), 100);
    assert_eq!(interner.max_published_id_reverse_slots_inspected(), 101);
    assert_eq!(interner.all_entries_call_count(), 0);
    assert_eq!(interner.all_entries().len(), 1);
    assert_eq!(interner.all_entries_call_count(), 1);
}

#[test]
fn max_published_id_handles_empty_gaps_explicit_ids_and_retouch() {
    let interner = Interner::new();
    assert_eq!(interner.max_published_id(), 0);
    interner.touch_with_id("high", 100).unwrap();
    assert_eq!(interner.max_published_id(), 100);
    interner.touch_with_id("low", 3).unwrap();
    interner.touch_with_id("high", 100).unwrap();
    assert_eq!(interner.max_published_id(), 100);
    // Three max_published_id() calls: on the fresh interner (reverse len 1),
    // after touching id 100 (len 101), and after the retouch (len still 101):
    // 1 + 101 + 101 = 203.
    assert_eq!(interner.max_published_id_reverse_slots_inspected(), 203);
}

#[test]
fn test_all_entries() {
    let interner = Interner::new();
    interner.touch_ind("alpha").unwrap();
    interner.touch_ind("beta").unwrap();
    let entries = interner.all_entries();
    assert_eq!(entries.len(), 2);
    // slot 0 is sentinel, entries start at 1
    let ids: Vec<u64> = entries.iter().map(|(k, _)| k.id()).collect();
    assert!(ids.contains(&1));
    assert!(ids.contains(&2));
}

#[test]
fn test_entries_in_id_range() {
    let interner = Interner::new();
    interner.touch_ind("a").unwrap();
    interner.touch_ind("b").unwrap();
    interner.touch_ind("c").unwrap();
    interner.touch_ind("d").unwrap();

    // Range: ids > 1, ≤ 3  → ids 2, 3
    let entries = interner.entries_in_id_range(1, 3);
    assert_eq!(entries.len(), 2);
    let ids: Vec<u64> = entries.iter().map(|(k, _)| k.id()).collect();
    assert!(ids.contains(&2));
    assert!(ids.contains(&3));
}

#[test]
fn test_entries_in_id_range_empty() {
    let interner = Interner::new();
    interner.touch_ind("x").unwrap();
    // lo > hi → empty
    let entries = interner.entries_in_id_range(10, 5);
    assert!(entries.is_empty());
}

#[test]
fn test_entries_after() {
    let interner = Interner::new();
    interner.touch_ind("p").unwrap();
    interner.touch_ind("q").unwrap();
    interner.touch_ind("r").unwrap();

    let (entries, high_water) = interner.entries_after(0);
    assert_eq!(entries.len(), 3);
    assert_eq!(high_water, 3);
}

#[test]
fn test_entries_after_with_gap() {
    let interner = Interner::new();
    interner.touch_ind("a").unwrap();
    // intern next one — ids are 1, 2
    let (entries, high_water) = interner.entries_after(5);
    // lo (6) > hi_full (2) → empty
    assert!(entries.is_empty());
    assert_eq!(high_water, 5);
}

#[test]
fn test_get_str_unknown_id() {
    let interner = Interner::new();
    let unknown = InternerKey::new(999);
    assert_eq!(interner.get_str(&unknown), None);
}

#[test]
fn test_get_ind_unknown_key() {
    let interner = Interner::new();
    assert_eq!(interner.get_ind("nonexistent"), None);
}

#[test]
fn test_with_str_callback() {
    let interner = Interner::new();
    let touch = interner.touch_ind("hello").unwrap();
    let key = touch.key().clone();
    let result = interner.with_str(&key, |s| s.to_uppercase());
    assert_eq!(result, Some("HELLO".to_string()));
}

#[test]
fn test_with_str_unknown_id() {
    let interner = Interner::new();
    let unknown = InternerKey::new(999);
    assert!(interner.with_str(&unknown, |_| "called").is_none());
}

#[test]
fn test_make_key() {
    let interner = Interner::new();
    let key = interner.make_key(42);
    assert_eq!(key.id(), 42);
}

// ---------------------------------------------------------------------------
// UserKey: construction, Display, Borrow<str>, FromStr, serde
// ---------------------------------------------------------------------------

#[test]
fn interner_touch_max_epoch_does_not_materialize_all_entries() {
    let interner = Interner::new();
    interner.touch_with_id("published", 12_345).unwrap();
    assert_eq!(interner.all_entries_call_count(), 0);
    assert_eq!(interner.max_published_id(), 12_345);
    assert_eq!(interner.max_published_id_reverse_slots_inspected(), 12_346);
    assert_eq!(interner.all_entries_call_count(), 0);
    interner.all_entries();
    assert_eq!(interner.all_entries_call_count(), 1);
}
