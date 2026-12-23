//! FK1-D §4: authorization-delivered dictionary cache tests.

use shamir_connect::common::wire::RepoDictionarySnapshot;

use crate::error::ClientError;
use crate::interner_cache::{DictionaryCache, FieldMap};

fn snapshot(
    db: &str,
    repo: &str,
    inc: [u8; 16],
    watermark: u64,
    entries: &[(u64, &str)],
) -> RepoDictionarySnapshot {
    RepoDictionarySnapshot {
        database: db.to_owned(),
        repo: repo.to_owned(),
        incarnation: inc,
        watermark,
        complete: true,
        entries: entries
            .iter()
            .map(|(id, name)| (*id, (*name).to_owned()))
            .collect(),
    }
}

fn incomplete(db: &str, repo: &str, inc: [u8; 16]) -> RepoDictionarySnapshot {
    RepoDictionarySnapshot {
        database: db.to_owned(),
        repo: repo.to_owned(),
        incarnation: inc,
        watermark: 0,
        complete: false,
        entries: Vec::new(),
    }
}

const INC_A: [u8; 16] = [1; 16];
const INC_B: [u8; 16] = [2; 16];

#[test]
fn populate_from_auth_snapshots() {
    let cache = DictionaryCache::new();
    let snapshots = [
        snapshot("db", "r1", INC_A, 2, &[(1, "a"), (2, "b")]),
        snapshot("db", "r2", INC_B, 1, &[(1, "x")]),
    ];
    cache
        .apply_snapshots(&snapshots)
        .expect("complete snapshots apply");
    let (inc, map) = cache.repo_dictionary("db", "r1").expect("r1 cached");
    assert_eq!(inc, INC_A);
    assert_eq!(map.id_of("a"), Some(1));
    assert_eq!(map.id_of("b"), Some(2));
    assert_eq!(map.name_of(1), Some("a".to_owned()));
    assert_eq!(map.name_of(2), Some("b".to_owned()));
    assert!(map.is_populated());
    assert_eq!(
        map.entries(),
        vec![(1, "a".to_owned()), (2, "b".to_owned())]
    );
    assert_eq!(cache.incarnation_of("db", "r2"), Some(INC_B));
}

#[test]
fn refresh_with_new_incarnation_replaces() {
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "a")])])
        .expect("first apply");
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_B, 2, &[(1, "a"), (2, "b")])])
        .expect("fresh auth replaces wholesale");
    let (inc, map) = cache.repo_dictionary("db", "r").expect("r cached");
    assert_eq!(inc, INC_B);
    assert_eq!(
        map.entries(),
        vec![(1, "a".to_owned()), (2, "b".to_owned())]
    );
}

#[test]
fn miss_returns_none() {
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "a")])])
        .expect("apply");
    assert!(cache.repo_dictionary("db", "other").is_none());
    assert!(cache.incarnation_of("other", "r").is_none());
}

#[test]
fn stale_incarnation_discarded() {
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "old")])])
        .expect("apply Inc A");
    // Inc B snapshot lacking the old entry: the old mapping must NOT survive.
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_B, 2, &[(2, "new")])])
        .expect("apply Inc B");
    let (_, map) = cache.repo_dictionary("db", "r").expect("r cached");
    assert_eq!(map.name_of(1), None);
    assert_eq!(map.name_of(2), Some("new".to_owned()));
}

#[test]
fn incomplete_snapshot_leaves_unpopulated() {
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[incomplete("db", "r", INC_A)])
        .expect("incomplete apply");
    let (inc, map) = cache.repo_dictionary("db", "r").expect("inc recorded");
    assert_eq!(inc, INC_A);
    assert!(map.entries().is_empty());
    assert!(!map.is_populated());
}

#[test]
fn incomplete_with_entries_refused() {
    let cache = DictionaryCache::new();
    let mut bad = incomplete("db", "r", INC_A);
    bad.entries.push((1, "a".to_owned()));
    match cache.apply_snapshots(&[bad]) {
        Err(ClientError::Protocol(msg)) => {
            assert!(msg.contains("incomplete"), "unexpected message: {msg}");
        }
        other => panic!("expected ClientError::Protocol, got {other:?}"),
    }
}

#[test]
fn merge_touch_with_matching_fence_updates_both_maps_without_moving_watermark() {
    let cache = DictionaryCache::new();
    let legacy = FieldMap::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "a")])])
        .expect("snapshot applies");
    assert!(cache.merge_touch("db", "r", INC_A, &[(2, "b".to_owned())], 2, &legacy));
    let (inc, map) = cache.repo_dictionary("db", "r").expect("cached");
    assert_eq!(inc, INC_A);
    assert_eq!(map.id_of("a"), Some(1));
    assert_eq!(map.id_of("b"), Some(2));
    assert_eq!(map.complete_epoch(), 1, "sparse touch keeps completeness W");
    assert_eq!(map.observed_epoch(), 2);
    assert_eq!(legacy.id_of("b"), Some(2));
    assert_eq!(legacy.observed_epoch(), 2);
}

#[test]
fn merge_touch_after_entry_replacement_is_skipped_atomically() {
    let cache = DictionaryCache::new();
    let legacy = FieldMap::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "a")])])
        .expect("first auth");
    // §B.7: a fresh authorization replaces the entry (new Inc) while the
    // touch reply fenced on INC_A is still in flight.
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_B, 2, &[(2, "new")])])
        .expect("fresh auth replaces");
    assert!(
        !cache.merge_touch("db", "r", INC_A, &[(1, "stale".to_owned())], 1, &legacy),
        "stale fence must not merge into the replaced entry"
    );
    let (inc, map) = cache.repo_dictionary("db", "r").expect("replaced entry");
    assert_eq!(inc, INC_B);
    assert_eq!(map.name_of(1), None, "stale pair not in replaced mirror");
    assert_eq!(map.id_of("stale"), None);
    assert_eq!(map.observed_epoch(), 2);
    assert_eq!(legacy.id_of("stale"), None, "legacy map untouched");
    assert_eq!(legacy.observed_epoch(), 0);
}

#[test]
fn dump_with_new_incarnation_clears_legacy_and_discards_prior_touch() {
    let cache = DictionaryCache::new();
    let legacy = FieldMap::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "old")])])
        .expect("snapshot applies");
    legacy.insert_entry("old", 1);
    // A touch fenced on INC_A lands just before the replacement dump.
    assert!(cache.merge_touch("db", "r", INC_A, &[(2, "touched".to_owned())], 2, &legacy));
    assert_eq!(legacy.id_of("touched"), Some(2));
    // The new-incarnation dump clears the legacy map and replaces the entry
    // in the same atomic step; the pre-replacement touch must vanish.
    cache
        .record_dump(
            "db",
            "r",
            INC_B,
            3,
            &legacy,
            |legacy, incarnation_changed| {
                assert!(incarnation_changed, "new incarnation discards the old map");
                legacy.clear();
                legacy.insert_entry("fresh", 1);
                Ok(())
            },
        )
        .expect("dump records");
    let (inc, map) = cache.repo_dictionary("db", "r").expect("replaced entry");
    assert_eq!(inc, INC_B);
    assert_eq!(map.id_of("touched"), None, "stale touch gone from mirror");
    assert_eq!(map.id_of("fresh"), Some(1));
    assert_eq!(map.complete_epoch(), 3);
    assert_eq!(legacy.id_of("touched"), None, "legacy cleared on new Inc");
    assert_eq!(legacy.id_of("old"), None);
    assert_eq!(legacy.id_of("fresh"), Some(1));
    // Any later touch still fenced on INC_A is refused and caches nothing.
    assert!(
        !cache.merge_touch("db", "r", INC_A, &[(4, "late".to_owned())], 4, &legacy),
        "old fence cannot populate the new entry"
    );
    assert_eq!(legacy.id_of("late"), None);
    assert_eq!(map.id_of("late"), None);
}

#[test]
fn merge_touch_without_entry_applies_nothing() {
    let cache = DictionaryCache::new();
    let legacy = FieldMap::new();
    assert!(!cache.merge_touch("db", "r", INC_A, &[(1, "a".to_owned())], 1, &legacy));
    assert_eq!(legacy.id_of("a"), None);
    assert_eq!(legacy.observed_epoch(), 0);
    assert!(cache.repo_dictionary("db", "r").is_none());
}
