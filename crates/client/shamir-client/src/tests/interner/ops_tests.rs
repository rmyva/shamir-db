use shamir_types::mpack;
use shamir_types::types::value::{QueryValue, Value};

use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_query_types::admin::DictionaryDumpReceipt;
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;

use super::{
    apply_dump_to_field_map, apply_touched_pairs, dval_row_map, try_deintern_map,
    validate_bijection,
};
use crate::error::ClientError;
use crate::interner_cache::{DictionaryCache, FieldMap};

#[test]
fn malformed_id_rows_are_not_partial_records() {
    let fields = FieldMap::new();
    fields.insert_entry("first", 1);
    fields.insert_entry("second", 2);
    let malformed: &[&[u8]] = &[
        &[0x81],
        &[0x82, 0xc4, 1, 1, 42],
        &[0x81, 0xc4, 1, 1, 0x81, 0xc4, 1, 2],
        // Nested array and map headers promise more elements than supplied.
        &[0x81, 0xc4, 1, 1, 0x92, 42],
        &[0x81, 0xc4, 1, 1, 0x82, 0xc4, 1, 2, 42],
        // A complete nested map with a non-canonical three-byte id key.
        &[0x81, 0xc4, 1, 1, 0x81, 0xc4, 3, 1, 2, 3, 42],
        &[0x81, 0xc4, 1, 1, 0x91, 0x81, 0xa1, b'x', 1],
        &[0x81, 0xc4, 1, 1, 42, 0xc0],
        &[0x82, 0xc4, 1, 1, 42, 0xc4, 1, 1, 43],
    ];
    for bytes in malformed {
        assert!(try_deintern_map(bytes, &fields).is_err(), "{bytes:?}");
    }
    let row = try_deintern_map(&[0x81, 0xc4, 1, 1, 42], &fields)
        .unwrap()
        .unwrap();
    assert_eq!(row.get("first"), Some(&Value::Int(42)));
    let nested = [0x81, 0xc4, 1, 1, 0x91, 0x81, 0xc4, 1, 2, 42];
    let row = try_deintern_map(&nested, &fields).unwrap().unwrap();
    assert_eq!(row, mpack!({ "first": [ { "second": 42 } ] }));
    assert!(try_deintern_map(&[0x81, 0xc4, 1, 2, 42], &FieldMap::new())
        .unwrap()
        .is_none());
}

fn dump_receipt(watermark: u64, entries: &[(u64, &str)]) -> DictionaryDumpReceipt {
    DictionaryDumpReceipt {
        incarnation: [7; 16],
        watermark,
        entries: entries
            .iter()
            .map(|(id, name)| (*id, (*name).to_owned()))
            .collect(),
    }
}

#[test]
fn field_map_clear_discards_both_directions_and_watermarks() {
    let fm = FieldMap::new();
    fm.insert_entry("alpha", 3);
    fm.set_complete_epoch(5);
    fm.set_observed_epoch(7);
    assert_eq!(fm.id_of("alpha"), Some(3));
    assert_eq!(fm.name_of(3).as_deref(), Some("alpha"));
    fm.clear();
    assert_eq!(fm.id_of("alpha"), None, "name direction discarded");
    assert_eq!(fm.name_of(3), None, "id direction discarded");
    assert_eq!(fm.complete_epoch(), 0, "completeness watermark discarded");
    assert_eq!(fm.epoch(), 0);
    assert_eq!(fm.observed_epoch(), 0, "observed high discarded");
}

#[test]
fn delta_refresh_refuses_watermark_regression() {
    let fm = FieldMap::new();
    let err = apply_dump_to_field_map(&fm, &dump_receipt(4, &[(4, "old")]), Some(5))
        .expect_err("watermark below requested since must be refused");
    assert!(
        matches!(&err, crate::error::ClientError::Protocol(m) if m.contains("regressed")),
        "{err}"
    );
    assert_eq!(fm.id_of("old"), None, "nothing merged on refusal");
}

#[test]
fn delta_refresh_refuses_entry_outside_requested_interval() {
    let fm = FieldMap::new();
    let err = apply_dump_to_field_map(&fm, &dump_receipt(6, &[(5, "edge")]), Some(5))
        .expect_err("entry at or below since is outside the interval");
    assert!(
        matches!(&err, crate::error::ClientError::Protocol(m) if m.contains("outside the requested interval")),
        "{err}"
    );
    assert_eq!(fm.id_of("edge"), None, "nothing merged on refusal");
}

#[test]
fn delta_refresh_applies_interval_entries_and_advances_watermark() {
    let fm = FieldMap::new();
    apply_dump_to_field_map(&fm, &dump_receipt(6, &[(6, "fresh")]), Some(5))
        .expect("in-interval delta applies");
    assert_eq!(fm.id_of("fresh"), Some(6));
    assert_eq!(fm.complete_epoch(), 6);
}

#[test]
fn merge_refuses_name_rebound_to_different_id_and_leaves_cache_untouched() {
    let fm = FieldMap::new();
    fm.insert_entry("a", 1);
    let err = apply_dump_to_field_map(&fm, &dump_receipt(2, &[(1, "a"), (2, "a")]), None)
        .expect_err("name bound to a different id must be refused");
    let crate::error::ClientError::Protocol(message) = &err else {
        panic!("expected Protocol error, got {err:?}");
    };
    assert!(
        message.contains('a') && message.contains('1') && message.contains('2'),
        "error must name both sides: {message}"
    );
    assert_eq!(fm.id_of("a"), Some(1), "existing binding kept");
    assert_eq!(fm.name_of(2), None, "conflicting pair not applied");
    assert_eq!(fm.complete_epoch(), 0, "watermark not advanced on refusal");
}

#[test]
fn merge_refuses_id_rebound_to_different_name_and_leaves_cache_untouched() {
    let fm = FieldMap::new();
    fm.insert_entry("a", 1);
    let err = apply_dump_to_field_map(&fm, &dump_receipt(2, &[(1, "b")]), None)
        .expect_err("id bound to a different name must be refused");
    let crate::error::ClientError::Protocol(message) = &err else {
        panic!("expected Protocol error, got {err:?}");
    };
    assert!(
        message.contains('1') && message.contains('a') && message.contains('b'),
        "error must name both sides: {message}"
    );
    assert_eq!(fm.name_of(1).as_deref(), Some("a"), "existing binding kept");
    assert_eq!(fm.id_of("b"), None, "conflicting pair not applied");
}

#[test]
fn merge_refuses_intra_batch_conflict_atomically() {
    let fm = FieldMap::new();
    let err = apply_dump_to_field_map(&fm, &dump_receipt(3, &[(1, "a"), (1, "b")]), None)
        .expect_err("one id bound to two names in one reply must be refused");
    let crate::error::ClientError::Protocol(message) = &err else {
        panic!("expected Protocol error, got {err:?}");
    };
    assert!(
        message.contains('1') && message.contains('a') && message.contains('b'),
        "error must name both sides: {message}"
    );
    assert_eq!(fm.len(), 0, "atomic: whole batch refused before any apply");
    assert_eq!(fm.complete_epoch(), 0);
}

#[test]
fn validate_bijection_accepts_consistent_pairs_and_repeats() {
    let fm = FieldMap::new();
    let pairs = vec![(1u64, "a".to_owned()), (2u64, "b".to_owned())];
    validate_bijection(&fm, &pairs).expect("distinct name/id pairs are a bijection");
    validate_bijection(&fm, &pairs).expect("replaying the same pairs stays a bijection");
    fm.insert_entry("a", 1);
    validate_bijection(&fm, &pairs).expect("already-cached identical pair is not a conflict");
}

const INC_A: [u8; 16] = [1; 16];
const INC_B: [u8; 16] = [2; 16];

fn dictionary_snapshot(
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

#[test]
fn delta_refresh_refuses_hole_below_claimed_watermark() {
    let fm = FieldMap::new();
    fm.insert_entry("base", 5);
    fm.set_complete_epoch(5);
    let err = apply_dump_to_field_map(&fm, &dump_receipt(9, &[(6, "six"), (9, "nine")]), Some(5))
        .expect_err("ids missing from (5, 9] must be refused");
    let ClientError::Protocol(message) = &err else {
        panic!("expected Protocol error, got {err:?}");
    };
    assert!(message.contains("cover"), "message: {message}");
    assert!(
        message.contains('7') && message.contains('8'),
        "message must name the hole: {message}"
    );
    assert_eq!(fm.id_of("six"), None, "nothing merged on refusal");
    assert_eq!(fm.id_of("nine"), None);
    assert_eq!(fm.name_of(9), None);
    assert_eq!(fm.complete_epoch(), 5, "watermark unchanged on refusal");
}

#[test]
fn delta_refresh_refuses_empty_reply_claiming_progress() {
    let fm = FieldMap::new();
    fm.insert_entry("base", 5);
    fm.set_complete_epoch(5);
    let err = apply_dump_to_field_map(&fm, &dump_receipt(6, &[]), Some(5))
        .expect_err("an empty reply cannot cover (5, 6]");
    assert!(
        matches!(&err, ClientError::Protocol(m) if m.contains("cover")),
        "{err}"
    );
    assert_eq!(fm.complete_epoch(), 5);
}

#[test]
fn delta_refresh_refuses_impossible_future_watermark() {
    let fm = FieldMap::new();
    let err = apply_dump_to_field_map(&fm, &dump_receipt(u64::MAX, &[(6, "six")]), Some(5))
        .expect_err("a watermark beyond the delivered ids cannot be covered");
    assert!(
        matches!(&err, ClientError::Protocol(m) if m.contains("cover")),
        "{err}"
    );
    assert_eq!(fm.complete_epoch(), 0);
    assert_eq!(fm.id_of("six"), None);
}

#[test]
fn delta_refresh_accepts_full_interval_and_sparse_ids_above_watermark() {
    let fm = FieldMap::new();
    fm.insert_entry("base", 5);
    fm.set_complete_epoch(5);
    apply_dump_to_field_map(
        &fm,
        &dump_receipt(7, &[(6, "six"), (7, "seven"), (9, "sparse")]),
        Some(5),
    )
    .expect("(5, 7] is covered; id 9 above a hole does not block the merge");
    assert_eq!(fm.id_of("six"), Some(6));
    assert_eq!(fm.id_of("seven"), Some(7));
    assert_eq!(fm.id_of("sparse"), Some(9), "entry above W cached sparsely");
    assert_eq!(
        fm.complete_epoch(),
        7,
        "watermark advances only to receipt W"
    );
    assert_eq!(fm.observed_epoch(), 9);
}

#[test]
fn full_dump_refuses_hole_below_claimed_watermark() {
    let fm = FieldMap::new();
    let err = apply_dump_to_field_map(&fm, &dump_receipt(3, &[(1, "a"), (3, "c")]), None)
        .expect_err("a full dump claiming W=3 must cover ids 1..=3");
    assert!(
        matches!(&err, ClientError::Protocol(m) if m.contains("cover") && m.contains('2')),
        "{err}"
    );
    assert_eq!(fm.id_of("a"), None, "nothing merged on refusal");
    assert_eq!(fm.id_of("c"), None);
    assert_eq!(fm.complete_epoch(), 0);
}

#[test]
fn touch_apply_on_matching_fence_caches_both_maps() {
    let fm = FieldMap::new();
    fm.insert_entry("base", 1);
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[dictionary_snapshot("db", "repo", INC_A, 1, &[(1, "base")])])
        .expect("snapshot applies");
    apply_touched_pairs(
        &fm,
        &cache,
        "db",
        "repo",
        INC_A,
        &[(4, "touched".to_owned())],
        4,
    )
    .expect("matching fence applies");
    assert_eq!(fm.id_of("touched"), Some(4));
    assert_eq!(fm.observed_epoch(), 4);
    let (_, mirror) = cache.repo_dictionary("db", "repo").expect("entry present");
    assert_eq!(mirror.id_of("touched"), Some(4));
    assert_eq!(
        mirror.complete_epoch(),
        1,
        "sparse touch keeps completeness W"
    );
    assert_eq!(mirror.observed_epoch(), 4);
}

#[test]
fn touch_apply_after_dictionary_replacement_is_refused_and_caches_nothing() {
    let fm = FieldMap::new();
    fm.insert_entry("base", 1);
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[dictionary_snapshot("db", "repo", INC_A, 1, &[(1, "base")])])
        .expect("snapshot applies");
    // The fence was captured before the roundtrip; a fresh authorization
    // then replaces the entry with a new incarnation.
    cache
        .apply_snapshots(&[dictionary_snapshot("db", "repo", INC_B, 2, &[(2, "new")])])
        .expect("replacement applies");
    let err = apply_touched_pairs(
        &fm,
        &cache,
        "db",
        "repo",
        INC_A,
        &[(3, "stale".to_owned())],
        3,
    )
    .expect_err("stale-incarnation touch apply must be refused");
    assert!(
        matches!(&err, ClientError::Protocol(m) if m.contains("moved off fence")),
        "{err}"
    );
    let (inc, mirror) = cache.repo_dictionary("db", "repo").expect("entry present");
    assert_eq!(inc, INC_B);
    assert_eq!(mirror.id_of("stale"), None);
    assert_eq!(mirror.name_of(3), None);
    assert_eq!(mirror.observed_epoch(), 2);
    assert_eq!(fm.id_of("stale"), None);
    assert_eq!(fm.name_of(3), None);
    assert_eq!(fm.observed_epoch(), 1);
}

#[test]
fn touch_apply_after_new_incarnation_dump_leaves_cleared_legacy_map_alone() {
    let fm = FieldMap::new();
    fm.insert_entry("base", 5);
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[dictionary_snapshot("db", "repo", INC_A, 5, &[(5, "base")])])
        .expect("snapshot applies");
    // A dump from a new incarnation clears the legacy FieldMap and replaces
    // the dictionary entry atomically, while the touch reply was fenced on
    // INC_A.
    cache
        .record_dump(
            "db",
            "repo",
            INC_B,
            2,
            &fm,
            |legacy, incarnation_changed| {
                assert!(incarnation_changed, "new incarnation must replace");
                legacy.clear();
                legacy.insert_entry("fresh", 1);
                legacy.insert_entry("second", 2);
                legacy.set_complete_epoch(2);
                Ok(())
            },
        )
        .expect("new-inc dump records");
    let err = apply_touched_pairs(
        &fm,
        &cache,
        "db",
        "repo",
        INC_A,
        &[(9, "stale".to_owned())],
        9,
    )
    .expect_err("touch fenced on the replaced incarnation must be refused");
    assert!(
        matches!(&err, ClientError::Protocol(m) if m.contains("moved off fence")),
        "{err}"
    );
    assert_eq!(fm.id_of("stale"), None, "legacy map not populated");
    assert_eq!(
        fm.observed_epoch(),
        2,
        "legacy observed watermark untouched"
    );
    let (inc, mirror) = cache.repo_dictionary("db", "repo").expect("entry present");
    assert_eq!(inc, INC_B);
    assert_eq!(mirror.id_of("stale"), None);
    assert_eq!(mirror.name_of(9), None);
    assert_eq!(mirror.observed_epoch(), 2);
    assert_eq!(
        mirror.entries(),
        vec![(1, "fresh".to_owned()), (2, "second".to_owned())]
    );
}

#[test]
fn dval_uint_deinterns_to_unsigned_big_value() {
    let fields = FieldMap::new();
    fields.insert_entry("big", 1);
    let mut row = shamir_collections::new_map();
    row.insert(
        FieldId::new(1).expect("nonzero field id"),
        DVal::Uint(u64::MAX),
    );
    let value = dval_row_map(&row, &fields).expect("known field id resolves");
    assert_eq!(value.get("big"), Some(&QueryValue::from(u64::MAX)));
    assert!(matches!(value.get("big"), Some(Value::Big(_))));
}
