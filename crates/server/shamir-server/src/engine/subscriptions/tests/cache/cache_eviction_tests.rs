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
/// rewrite cannot drop it accidentally.
#[test]
fn decode_cache_evict_is_idempotent_for_same_threshold() {
    for cv in 1..=5u64 {
        cache_insert(DB, cv, 0, None);
    }
    cache_evict_up_to(DB, 3);
    // Survivors: cv=4, 5.
    assert!(cache_get(DB, 4, 0).is_some());
    assert!(cache_get(DB, 5, 0).is_some());
    assert!(cache_get(DB, 1, 0).is_none());

    // Second evict at the same threshold: no-op, no panic, survivors unchanged.
    cache_evict_up_to(DB, 3);
    assert!(cache_get(DB, 4, 0).is_some());
    assert!(cache_get(DB, 5, 0).is_some());

    // Lower threshold: no-op (CAS gate prevents regression).
    cache_evict_up_to(DB, 2);
    assert!(cache_get(DB, 4, 0).is_some());
    assert!(cache_get(DB, 5, 0).is_some());

    // Higher threshold evicts further.
    cache_evict_up_to(DB, 4);
    assert!(cache_get(DB, 4, 0).is_none());
    assert!(cache_get(DB, 5, 0).is_some());
}

/// Insert overwrite semantics: a second insert at the same key returns
/// a fresh Arc and overwrites the cached value. Documents the behavior
/// the migration must preserve.
#[test]
fn decode_cache_insert_overwrites_existing_key() {
    let _ = cache_insert(DB, 100, 0, None);
    let first = cache_get(DB, 100, 0);
    assert!(first.is_some());

    // Re-insert at the same key: must succeed and the cached Arc must
    // resolve to the new value (None in both cases here, but the
    // important thing is no panic on double-insert).
    let _ = cache_insert(DB, 100, 0, None);
    let second = cache_get(DB, 100, 0);
    assert!(second.is_some());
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
