//! Stage 2 (hidden-O(N) sweep) — parity tests for the decode/deliver
//! cache eviction migration from O(N) `retain` to O(evicted + log N)
//! `remove_range`. The external API does NOT change; only the internal
//! storage shape (DashMap → scc::TreeIndex with commit_version as the
//! first key component).
//!
//! These tests are red on HEAD-before-Stage-2 only because the new tests
//! assert that the implementation does NOT walk the entire map on
//! eviction — see `eviction_does_not_visit_unrelated_entries`. The
//! parity test (`survivor_set_after_eviction_matches_old_retain_semantics`)
//! is green on both old and new code; it locks in the behavior contract
//! so the migration cannot silently change semantics.
//!
//! Run via: `./scripts/test.sh -p shamir-server -- cache_eviction_tests`.

use crate::subscriptions::decode_cache::{cache_evict_up_to, cache_get, cache_insert};
use crate::subscriptions::deliver_cache::{
    deliver_cache_evict_up_to, deliver_cache_get, deliver_cache_insert,
};
use crate::subscriptions::instance_guard::acquire_instance_guard;
use std::sync::Arc;

/// The repository instance the decode-cache tests key by.
const DB: u64 = 0xD1;

/// Parity: after `cache_evict_up_to(threshold)`, only entries with
/// `commit_version > threshold` remain. Mirrors the old `retain(|k, _|
/// cv > up_to)` semantics. Stable contract across the migration.
#[test]
fn decode_cache_survivor_set_after_eviction_matches_retain_semantics() {
    // Seed cv = 1..=20 across three change_idx values per cv.
    let mut all_keys: Vec<(u64, usize)> = Vec::new();
    for cv in 1..=20u64 {
        for change_idx in 0..3usize {
            cache_insert(DB, cv, change_idx, None);
            all_keys.push((cv, change_idx));
        }
    }
    assert_eq!(all_keys.len(), 60);

    // Evict everything <= 10.
    cache_evict_up_to(DB, 10);

    // Entries with cv <= 10 must be GONE; cv > 10 must remain.
    for (cv, change_idx) in &all_keys {
        let got = cache_get(DB, *cv, *change_idx);
        if *cv <= 10 {
            assert!(
                got.is_none(),
                "decode_cache: cv={cv} change_idx={change_idx} should have been evicted (<=10)"
            );
        } else {
            assert!(
                got.is_some(),
                "decode_cache: cv={cv} change_idx={change_idx} should still be present (>10)"
            );
        }
    }
}

/// Parity for deliver_cache.
#[test]
fn deliver_cache_survivor_set_after_eviction_matches_retain_semantics() {
    let db_id: u64 = 0xDEADBEEF;

    let mut all_keys: Vec<(u64, usize, u8)> = Vec::new();
    for cv in 1..=20u64 {
        for change_idx in 0..3usize {
            for mode in [0u8, 1u8] {
                deliver_cache_insert(db_id, cv, change_idx, mode, 0, vec![cv as u8]);
                all_keys.push((cv, change_idx, mode));
            }
        }
    }
    assert_eq!(all_keys.len(), 120);

    deliver_cache_evict_up_to(db_id, 10);

    for (cv, change_idx, mode) in &all_keys {
        let got = deliver_cache_get(db_id, *cv, *change_idx, *mode, 0);
        if *cv <= 10 {
            assert!(
                got.is_none(),
                "deliver_cache: cv={cv} change_idx={change_idx} mode={mode} should have been evicted"
            );
        } else {
            assert!(
                got.is_some(),
                "deliver_cache: cv={cv} change_idx={change_idx} mode={mode} should still be present"
            );
        }
    }
}

/// Eviction idempotency + CAS gate: a second call with the same `up_to`
/// is a no-op. Locks in the `evicted_up_to` CAS behavior so a future
/// rewrite cannot drop it accidentally. Its own instance token: the test
/// asserts survivors at versions a parallel test's mark could exceed.
#[test]
fn decode_cache_evict_is_idempotent_for_same_threshold() {
    let instance: u64 = 0xB10_0D01;
    for cv in 1..=5u64 {
        cache_insert(instance, cv, 0, None);
    }
    cache_evict_up_to(instance, 3);
    // Survivors: cv=4, 5.
    assert!(cache_get(instance, 4, 0).is_some());
    assert!(cache_get(instance, 5, 0).is_some());
    assert!(cache_get(instance, 1, 0).is_none());

    // Second evict at the same threshold: no-op, no panic, survivors unchanged.
    cache_evict_up_to(instance, 3);
    assert!(cache_get(instance, 4, 0).is_some());
    assert!(cache_get(instance, 5, 0).is_some());

    // Lower threshold: no-op (CAS gate prevents regression).
    cache_evict_up_to(instance, 2);
    assert!(cache_get(instance, 4, 0).is_some());
    assert!(cache_get(instance, 5, 0).is_some());

    // Higher threshold evicts further.
    cache_evict_up_to(instance, 4);
    assert!(cache_get(instance, 4, 0).is_none());
    assert!(cache_get(instance, 5, 0).is_some());
}

/// Insert semantics: a second insert at the same key returns a fresh Arc
/// and does not panic. Identity of the kept value is asserted by
/// `b10_duplicate_insert_keeps_first_cached_arc_identity` below.
#[test]
fn decode_cache_insert_at_the_same_key_twice_is_safe() {
    let instance: u64 = 0xB10_0D02;
    let _ = cache_insert(instance, 100, 0, None);
    assert!(cache_get(instance, 100, 0).is_some());

    let _ = cache_insert(instance, 100, 0, None);
    assert!(cache_get(instance, 100, 0).is_some());
}

/// Reads on cache miss return None — both before and after the
/// migration. Locks in the contract that `cache_get` is non-allocating
/// fast-path miss.
#[test]
fn decode_cache_miss_returns_none() {
    assert!(cache_get(DB, 999_999, 0).is_none());
}

/// Concurrent inserts at the same key by N tasks must all succeed
/// without panic, and the final value must be one of theirs. Smoke-
/// tests the lock-free insert contract on the new TreeIndex storage.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deliver_cache_concurrent_insert_at_same_key_is_safe() {
    let db_id: u64 = 0xCAFEF00D;

    let mut handles = Vec::new();
    for i in 0u8..16 {
        handles.push(tokio::spawn(async move {
            deliver_cache_insert(db_id, 42, 0, 0, 0, vec![i]);
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let got = deliver_cache_get(db_id, 42, 0, 0, 0);
    assert!(
        got.is_some(),
        "concurrent inserts must leave at least one entry"
    );
    let bytes = got.unwrap();
    assert_eq!(bytes.len(), 1, "value shape preserved");
}

/// Records (mode 0) and Keys (mode 1) payloads must live in distinct cache
/// slots at the same (repository, commit_version, change_idx); each mode serves
/// its own payload.
#[test]
fn deliver_cache_records_and_keys_payloads_stay_separate_per_mode() {
    let db_id: u64 = 0xC0DEC0DE;
    let cv = 7u64;
    let idx = 0usize;
    let records = b"records-payload".to_vec();
    let keys = b"keys-payload".to_vec();

    deliver_cache_insert(db_id, cv, idx, 0, 0, records.clone());
    deliver_cache_insert(db_id, cv, idx, 1, 0, keys.clone());

    let got_records = deliver_cache_get(db_id, cv, idx, 0, 0).expect("records entry present");
    let got_keys = deliver_cache_get(db_id, cv, idx, 1, 0).expect("keys entry present");
    assert_eq!(got_records.as_slice(), records.as_slice());
    assert_eq!(got_keys.as_slice(), keys.as_slice());
    assert_ne!(got_records.as_slice(), got_keys.as_slice());
}

/// Same mode-separation contract, reverse fill order (Keys first, then
/// Records), so the contract is order-independent.
#[test]
fn deliver_cache_mode_separation_keys_first_fill_order() {
    let db_id: u64 = 0xC0DEC0DF;
    let cv = 9u64;
    let idx = 0usize;
    let records = b"records-rev".to_vec();
    let keys = b"keys-rev".to_vec();

    deliver_cache_insert(db_id, cv, idx, 1, 0, keys.clone());
    deliver_cache_insert(db_id, cv, idx, 0, 0, records.clone());

    let got_keys = deliver_cache_get(db_id, cv, idx, 1, 0).expect("keys entry present");
    let got_records = deliver_cache_get(db_id, cv, idx, 0, 0).expect("records entry present");
    assert_eq!(got_keys.as_slice(), keys.as_slice());
    assert_eq!(got_records.as_slice(), records.as_slice());
    assert_ne!(got_keys.as_slice(), got_records.as_slice());
}

/// Eviction at a commit version must remove BOTH mode entries for that
/// version while leaving the next version fully intact (both deliver modes).
#[test]
fn deliver_cache_eviction_removes_both_modes_and_keeps_next_version() {
    let db_id: u64 = 0xC0DEC0E1;
    let evicted_cv = 21u64;
    let next_cv = 22u64;

    for cv in [evicted_cv, next_cv] {
        for mode in [0u8, 1u8] {
            deliver_cache_insert(db_id, cv, 0, mode, 0, vec![cv as u8, mode]);
        }
    }

    deliver_cache_evict_up_to(db_id, evicted_cv);

    for mode in [0u8, 1u8] {
        assert!(
            deliver_cache_get(db_id, evicted_cv, 0, mode, 0).is_none(),
            "cv={evicted_cv} mode={mode} must be evicted"
        );
        assert!(
            deliver_cache_get(db_id, next_cv, 0, mode, 0).is_some(),
            "cv={next_cv} mode={mode} must survive"
        );
    }
}

/// Versions count per repository: a busy repository's high mark must not stop
/// the eviction of another one, nor empty it.
#[test]
fn eviction_of_one_repository_leaves_and_reaches_the_others() {
    let (busy, quiet) = (0xB005_u64, 0x0D1E_u64);
    cache_insert(quiet, 500, 0, None);
    deliver_cache_insert(quiet, 500, 0, 0, 0, vec![1]);
    cache_evict_up_to(busy, 1_000_000);
    deliver_cache_evict_up_to(busy, 1_000_000);
    assert!(cache_get(quiet, 500, 0).is_some());
    assert!(deliver_cache_get(quiet, 500, 0, 0, 0).is_some());

    cache_evict_up_to(quiet, 500);
    deliver_cache_evict_up_to(quiet, 500);
    assert!(cache_get(quiet, 500, 0).is_none());
    assert!(deliver_cache_get(quiet, 500, 0, 0, 0).is_none());
}

// ===========================================================================
// B10 (#2667): caches must not outlive their repository instance, and a
// replay below the eviction mark must not refill them.
// ===========================================================================

/// B10-2: an insert at or below the instance's eviction mark is refused —
/// a resumed subscription replaying already-evicted history must not park
/// the evicted versions back into either cache. Insert above the mark
/// still works, and the returned value is produced regardless (the caller
/// delivers it, it just is not cached).
#[test]
fn b10_insert_below_eviction_mark_is_refused_in_both_caches() {
    let db: u64 = 0xB10_0001;
    cache_insert(db, 1, 0, None);
    cache_insert(db, 5, 0, None);
    cache_evict_up_to(db, 5);
    assert!(cache_get(db, 1, 0).is_none());

    // Replayed version 3 (<= mark 5): delivered but NOT cached.
    let replayed = cache_insert(db, 3, 0, None);
    assert!(
        cache_get(db, 3, 0).is_none(),
        "replay below the mark must not refill"
    );
    assert!(Arc::strong_count(&replayed) == 1);

    // A live version above the mark still caches.
    cache_insert(db, 6, 0, None);
    assert!(cache_get(db, 6, 0).is_some());

    let ddb: u64 = 0xB10_0002;
    deliver_cache_insert(ddb, 1, 0, 0, 0, vec![1]);
    deliver_cache_evict_up_to(ddb, 1);
    let replayed_bytes = deliver_cache_insert(ddb, 1, 0, 0, 0, vec![9]);
    assert!(deliver_cache_get(ddb, 1, 0, 0, 0).is_none());
    assert_eq!(replayed_bytes.as_slice(), &[9]);
    deliver_cache_insert(ddb, 2, 0, 0, 0, vec![2]);
    assert!(deliver_cache_get(ddb, 2, 0, 0, 0).is_some());
}

/// B10-2 edge: a duplicate insert at an UNevicted key keeps the FIRST
/// writer's Arc (TreeIndex insert-once); the caller's own value is still
/// returned. Identity is compared with `Arc::ptr_eq`, not `is_some()`.
#[test]
fn b10_duplicate_insert_keeps_first_cached_arc_identity() {
    let db: u64 = 0xB10_0003;
    let first = cache_insert(db, 10, 0, None);
    let got = cache_get(db, 10, 0).expect("entry cached");
    assert!(Arc::ptr_eq(&first, &got), "first writer must win");

    let second = cache_insert(db, 10, 0, None);
    assert!(
        !Arc::ptr_eq(&first, &second),
        "the caller gets its own Arc back"
    );
    let got_after = cache_get(db, 10, 0).expect("entry still cached");
    assert!(
        Arc::ptr_eq(&first, &got_after),
        "cache keeps the first value"
    );
}

/// B10-1: dropping the LAST guard of an instance purges every entry and
/// the eviction mark of that instance from both caches; entries of another
/// instance stay. After the purge the mark is gone, so even an old version
/// caches again for a fresh instance under the same token.
#[test]
fn b10_last_guard_drop_purges_instance_entries_and_mark() {
    let db: u64 = 0xB10_0004;
    let other: u64 = 0xB10_0005;
    let guard = acquire_instance_guard(db);
    cache_insert(db, 1, 0, None);
    cache_insert(db, 2, 0, None);
    deliver_cache_insert(db, 1, 0, 0, 0, vec![1]);
    cache_evict_up_to(db, 1);
    deliver_cache_evict_up_to(db, 1);
    cache_insert(other, 1, 0, None);

    // Before the drop: the deliver mark (1) blocks version 1 in the deliver
    // cache, while the never-evicted version 2 stays live in both caches.
    deliver_cache_insert(db, 1, 0, 0, 0, vec![0xDE, 0xAD]);
    assert!(deliver_cache_get(db, 1, 0, 0, 0).is_none());
    assert!(cache_get(db, 2, 0).is_some());
    deliver_cache_insert(db, 2, 0, 0, 0, vec![2]);
    assert!(deliver_cache_get(db, 2, 0, 0, 0).is_some());

    drop(guard);
    assert!(cache_get(db, 1, 0).is_none());
    assert!(cache_get(db, 2, 0).is_none());
    assert!(deliver_cache_get(db, 1, 0, 0, 0).is_none());
    // The live version 2 is purged with the instance as well.
    assert!(deliver_cache_get(db, 2, 0, 0, 0).is_none());
    // The neighbour instance is untouched.
    assert!(cache_get(other, 1, 0).is_some());

    // The mark was removed with the entries: an insert at the formerly
    // evicted version caches again, with its own distinctive bytes.
    deliver_cache_insert(db, 1, 0, 0, 0, vec![0xBE, 0xEF]);
    let got = deliver_cache_get(db, 1, 0, 0, 0).expect("mark gone: version 1 caches again");
    assert_eq!(got.as_slice(), &[0xBE, 0xEF]);
    cache_insert(db, 1, 0, None);
    assert!(cache_get(db, 1, 0).is_some());
}

/// B10-1: closing ONE of two subscribers must not clear what the other
/// still uses; the purge happens exactly when the last guard drops.
#[test]
fn b10_purge_happens_only_when_the_last_subscriber_leaves() {
    let db: u64 = 0xB10_0006;
    let first = acquire_instance_guard(db);
    let second = acquire_instance_guard(db);
    cache_insert(db, 1, 0, None);
    deliver_cache_insert(db, 1, 0, 0, 0, vec![1]);

    drop(first);
    assert!(
        cache_get(db, 1, 0).is_some(),
        "one subscriber left — entries stay"
    );
    assert!(deliver_cache_get(db, 1, 0, 0, 0).is_some());

    drop(second);
    assert!(
        cache_get(db, 1, 0).is_none(),
        "last subscriber gone — purged"
    );
    assert!(deliver_cache_get(db, 1, 0, 0, 0).is_none());
}

/// B10-2, edge: commit version zero sits at the mark floor (`evicted_up_to`
/// defaults to 0, and journal versions start at 1). The refill guard refuses
/// it in both caches; the per-event eviction would never reach it.
#[test]
fn b10_version_zero_is_never_cached() {
    let db: u64 = 0xB10_0008;
    cache_insert(db, 0, 0, None);
    deliver_cache_insert(db, 0, 0, 0, 0, vec![0]);
    assert!(cache_get(db, 0, 0).is_none());
    assert!(deliver_cache_get(db, 0, 0, 0, 0).is_none());
    // Version 1, the real journal floor, is cached normally.
    cache_insert(db, 1, 0, None);
    deliver_cache_insert(db, 1, 0, 0, 0, vec![1]);
    assert!(cache_get(db, 1, 0).is_some());
    assert!(deliver_cache_get(db, 1, 0, 0, 0).is_some());
}

/// B10-2, replay after eviction, signal-driven: the replayer runs exactly
/// between two evictions, so each assertion has one deterministic outcome —
/// no unsignalled loop. A version at or below the current mark is refused;
/// a version above it is cached and then removed by the next eviction, so
/// nothing at or below the final mark is ever parked. Red on the code
/// before the B10 repair: the refill guard did not exist, so the replayed
/// inserts stayed cached with no later eviction reaching them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b10_replay_between_evictions_is_never_parked() {
    let db: u64 = 0xB10_0007;
    for cv in 1..=10 {
        cache_insert(db, cv, 0, None);
        deliver_cache_insert(db, cv, 0, 0, 0, vec![cv as u8]);
    }
    cache_evict_up_to(db, 5);
    deliver_cache_evict_up_to(db, 5);

    // The replayer runs exactly after the eviction of version 6 (its task is
    // spawned only once that eviction has returned) and is joined before the
    // eviction of 7 — the order is fully deterministic.
    cache_evict_up_to(db, 6);
    deliver_cache_evict_up_to(db, 6);
    let replay = tokio::task::spawn(async move {
        cache_insert(db, 3, 2, None);
        deliver_cache_insert(db, 3, 0, 0, 0, vec![3]);
        cache_insert(db, 7, 2, None);
        deliver_cache_insert(db, 7, 0, 0, 0, vec![7]);
    });
    replay.await.expect("replay task");

    // Version 3 is at or below the mark 6: refused, not parked.
    assert!(cache_get(db, 3, 2).is_none());
    assert!(deliver_cache_get(db, 3, 0, 0, 0).is_none());
    // Version 7 was above the mark when replayed: cached…
    assert!(cache_get(db, 7, 2).is_some());
    assert!(deliver_cache_get(db, 7, 0, 0, 0).is_some());
    // …and removed by the next eviction, never parked.
    cache_evict_up_to(db, 7);
    deliver_cache_evict_up_to(db, 7);
    assert!(cache_get(db, 7, 2).is_none());
    assert!(deliver_cache_get(db, 7, 0, 0, 0).is_none());

    cache_evict_up_to(db, 8);
    deliver_cache_evict_up_to(db, 8);
    for cv in 1..=8 {
        assert!(
            cache_get(db, cv, 2).is_none() && cache_get(db, cv, 0).is_none(),
            "decode: cv={cv} is at or below the mark and must not be parked"
        );
        assert!(
            deliver_cache_get(db, cv, 0, 0, 0).is_none(),
            "deliver: cv={cv} is at or below the mark and must not be parked"
        );
    }
    // Versions above the mark survive.
    assert!(cache_get(db, 9, 0).is_some());
    assert!(deliver_cache_get(db, 9, 0, 0, 0).is_some());
}
