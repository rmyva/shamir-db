//! Hostile-input tests for `inner.rs::load` (defs blob, one framed postcard
//! decode), plus the defs strict refusal tests (trailing bytes, damaged state
//! tag, inflated covering length). Split from the former monolithic
//! `hostile_input.rs`; shared helpers live in `super::support`.
//!
//! The retired four-tier `bincode` chain (current → pre-`state` → pre-F-71
//! covering → V1) is gone: those blobs are old formats and every one of them —
//! including the "ambiguous prefix" shapes the chain used to lift to
//! `state = Ready` — must now be refused.

use super::support::*;
use crate::durable_family::FAMILY_SORTED_DEFS;

/// Structural offsets inside the defs payload, derived from the writer's
/// shape (varints, in field order) and asserted against the producer bytes in
/// every test that uses them. The seed's values all fit a one-byte varint
/// (`name_interned = 0x10`, the single path entry `0x20`, the covering path
/// `["a"]`), which is what makes the offsets below fixed:
///
/// ```text
///   [count][name][field_path len][path..][included len][inner len][str len]"a"
///   [ready_at_version][state]
/// ```
const COUNT_AT: usize = FAMILY_HEADER_BYTES;
const FIELD_PATH_LEN_AT: usize = COUNT_AT + 2;
const INCLUDED_LEN_AT: usize = FIELD_PATH_LEN_AT + 2;
/// `included len`, `inner len`, the covering segment's `str len` and its single
/// byte sit back to back, so `ready_at_version` follows four bytes later.
const READY_AT: usize = INCLUDED_LEN_AT + 4;
const STATE_AT: usize = READY_AT + 1;

#[test]
fn hostile_sorted_defs_old_four_tier_blobs_refused() {
    // The producer's own bytes, with the family frame removed: no magic, no
    // family tag, no version — the shape every pre-migration record had. The
    // payload is the real encoder's, so these cases pin the FRAME dispatch
    // (design §3.1: an old file fails closed, it is never decoded).
    let (framed, _) = produce_defs_seed();
    let unframed = framed[FAMILY_HEADER_BYTES..].to_vec();
    let truncated = unframed[..unframed.len() - 1].to_vec();

    let fixtures: Vec<(&str, Vec<u8>)> = vec![
        ("unframed payload", unframed),
        ("unframed truncated payload", truncated),
    ];
    for (label, fixture) in fixtures {
        let name = format!("sorted defs old blob refused: {label}");
        run_case(&name, move || match defs_loader()(&fixture) {
            Err(DbError::Codec(message)) => assert!(
                message.contains("unsupported old format"),
                "{label}: refusal must name the old format, got {message}"
            ),
            Err(e) => panic!("{label}: non-Codec error {e}"),
            Ok(v) => panic!(
                "{label}: old-format blob accepted as {v:?} ({} definitions), input {}",
                v.len(),
                hex_head(&fixture)
            ),
        });
    }
}

/// Encoder layout controls for the covering-def seed, asserted here so every
/// rewrite below sits where the ENCODER puts the field.
#[test]
fn hostile_sorted_defs_accepted_seed_roundtrip() {
    run_case("sorted defs accepted-seed control roundtrip", || {
        let (bytes, value) = produce_defs_seed();
        assert_eq!(bytes[FAMILY_HEADER_BYTES - 2], FAMILY_SORTED_DEFS);
        assert_eq!(
            bytes[COUNT_AT],
            1,
            "producer must declare one definition; input {}",
            hex_head(&bytes)
        );
        assert_eq!(
            bytes[FIELD_PATH_LEN_AT],
            1,
            "field_path length not where the encoder puts it; input {}",
            hex_head(&bytes)
        );
        assert_eq!(
            bytes[INCLUDED_LEN_AT],
            1,
            "included_fields length not where the encoder puts it; input {}",
            hex_head(&bytes)
        );
        assert_eq!(
            bytes[READY_AT],
            7,
            "ready_at_version not where the encoder puts it; input {}",
            hex_head(&bytes)
        );
        assert_eq!(
            bytes[STATE_AT],
            1,
            "Building tag not where the encoder puts it; input {}",
            hex_head(&bytes)
        );
        assert_seed_roundtrip(
            "sorted defs",
            &defs_loader(),
            FAMILY_SORTED_DEFS,
            &bytes,
            &value,
            MAX_DEFS_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_defs_empty_is_documented_ok() {
    run_case(
        "sorted defs empty bytes and absent key are Ok(no defs)",
        || {
            let load = defs_loader();
            // Empty stored value is documented Ok (inner.rs is_empty branch).
            assert!(
                load(&[]).expect("empty bytes").is_empty(),
                "empty bytes must load zero definitions"
            );
            // Absent key (fresh store) is documented Ok (NotFound branch).
            let store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
            assert!(
                block_on(SortedIndexManager::new(store))
                    .expect("fresh manager")
                    .iter_indexes()
                    .is_empty(),
                "absent key must load zero definitions"
            );
        },
    );
}

#[test]
fn hostile_sorted_defs_proper_prefixes() {
    run_case("sorted defs every proper prefix is a Codec refusal", || {
        let (bytes, value) = produce_defs_seed();
        let load = defs_loader();
        run_prefix_cases(
            "sorted defs",
            &load,
            FAMILY_SORTED_DEFS,
            &bytes,
            value,
            MAX_DEFS_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_defs_single_byte_replacements() {
    run_case("sorted defs single-byte replacement matrix", || {
        let (bytes, value) = produce_defs_seed();
        let load = defs_loader();
        // Stride 2 on the small seed keeps the per-case manager build inside
        // the ~5 s budget while covering every second offset for all four
        // replacement bytes.
        run_mutation_matrix(
            "sorted defs replacement",
            &load,
            FAMILY_SORTED_DEFS,
            &value,
            &bytes,
            2,
            MAX_DEFS_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_defs_inflated_declared_lengths() {
    run_case(
        "sorted defs inflated declared lengths are typed refusals",
        || {
            let (bytes, _) = produce_defs_seed();
            let load = defs_loader();
            assert_eq!(
                bytes[COUNT_AT],
                1,
                "producer must declare one definition; input {}",
                hex_head(&bytes)
            );
            // A declared count above what the input can supply, at u32::MAX and
            // at u64::MAX.
            for len in [2u64, u32::MAX as u64, u64::MAX] {
                let mutated = set_declared_count(&bytes, len);
                assert_codec_refusal(
                    "sorted defs",
                    &format!("declared vec len {len}"),
                    &mutated,
                    load(&mutated),
                );
            }
            // Inflated field_path length (varint at a control-asserted offset).
            assert_eq!(bytes[FIELD_PATH_LEN_AT], 1);
            let mut mutated = bytes.clone();
            mutated[FIELD_PATH_LEN_AT] = 0x7f;
            assert_codec_refusal(
                "sorted defs",
                "declared field_path len 127",
                &mutated,
                load(&mutated),
            );
        },
    );
}

#[test]
fn hostile_sorted_defs_random_and_nesting_payloads() {
    run_case("sorted defs pseudo-random and nesting payloads", || {
        let load = defs_loader();
        assert_random_and_bomb("sorted defs", &load, FAMILY_SORTED_DEFS, 96);
    });
}

#[test]
fn hostile_sorted_defs_refusal_preserves_state() {
    run_case(
        "sorted defs refusal leaves the stored blob untouched",
        || {
            let (bytes, value) = produce_defs_seed();
            let store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
            block_on(store.set(defs_key(), Bytes::from(bytes.clone())))
                .expect("seed defs store set");
            // Valid control on the SAME store instance.
            let ok = block_on(SortedIndexManager::new(Arc::clone(&store)))
                .expect("valid control")
                .iter_indexes();
            assert_eq!(ok, value);
            // Hostile overwrite: the family magic is destroyed, so the record is
            // refused as an old/foreign format.
            let mut hostile = bytes.clone();
            hostile[0..4].copy_from_slice(b"BDDR");
            block_on(store.set(defs_key(), Bytes::from(hostile.clone())))
                .expect("tamper stored value");
            let err = block_on(SortedIndexManager::new(Arc::clone(&store)))
                .err()
                .expect("tampered defs must refuse");
            assert!(
                matches!(err, DbError::Codec(_)),
                "expected DbError::Codec, got {err}"
            );
            // Observable state after the refusal: the raw record is exactly the
            // hostile bytes — load neither rewrote nor deleted anything.
            let after = block_on(store.get(defs_key())).expect("record still present");
            assert_eq!(
                after.as_ref(),
                hostile.as_slice(),
                "failed load mutated or deleted the stored defs blob"
            );
            // Valid control again on the same store after restoring the seed.
            block_on(store.set(defs_key(), Bytes::from(bytes))).expect("restore");
            let back = block_on(SortedIndexManager::new(store))
                .expect("restored decode")
                .iter_indexes();
            assert_eq!(back, value, "same store no longer decodes valid input");
        },
    );
}

/// Strict full consumption: the framed defs decode refuses a producer seed with
/// a nonempty trailing suffix appended.
#[test]
fn hostile_sorted_defs_trailing_bytes_refused() {
    run_case("sorted defs seed + trailing byte must be refused", || {
        let (seed_bytes, _seed) = produce_defs_seed();
        let mut input = seed_bytes.clone();
        input.push(0xa5);
        assert_eq!(input.len(), seed_bytes.len() + 1);
        assert!(input.ends_with(&[0xa5]) && input[..seed_bytes.len()] == seed_bytes[..]);
        let input_hex = hex_head(&input);
        let window = Window::start();
        let result = defs_loader()(&input);
        let used = window.finish();
        assert!(
            used <= MAX_DEFS_ALLOC_BYTES,
            "trailing byte allocated {used} B"
        );
        assert!(
            matches!(result, Err(DbError::Codec(_))),
            "trailing byte must be refused with DbError::Codec, input {input_hex}"
        );
    });
}

/// A damaged CURRENT record — the `IndexState` variant ordinal at the last
/// payload byte replaced by the invalid ordinal 3 — must be refused by the
/// single decode, NOT lifted to `state = Ready` (there is no lifting tier any
/// more). A lift would make the planner serve an index whose durable record says
/// Building.
#[test]
fn hostile_sorted_defs_damaged_state_tag_refused() {
    run_case("damaged state tag must be refused", || {
        let load = defs_loader();
        let (bytes, seed) = produce_defs_seed();
        let mut damaged = bytes.clone();
        // Control: the state tag is exactly where the encoder puts it.
        assert_eq!(
            damaged[STATE_AT],
            1,
            "Building tag not where the encoder puts it; input {}",
            hex_head(&damaged)
        );
        damaged[STATE_AT] = 3;
        let damaged_hex = hex_head(&damaged);
        let window = Window::start();
        let result = load(&damaged);
        let used = window.finish();
        assert!(
            used <= MAX_DEFS_ALLOC_BYTES,
            "damaged tag allocated {used} B"
        );
        assert!(
            matches!(result, Err(DbError::Codec(_))),
            "damaged state tag must be refused with DbError::Codec, \
             input {damaged_hex}"
        );
        // Fixture check kept green: the UNDAMAGED seed still decodes to
        // the producer value (mutation explained by the layout controls).
        let ok = load(&bytes).expect("undamaged seed decodes");
        assert_eq!(ok, seed);
    });
}

/// An inflated `included_fields` length (the varint at the control-asserted
/// offset) must be refused — NOT silently accepted by a tier that reads only
/// `name_interned` + `field_path` and reloads a covering index with its
/// covering projection dropped.
#[test]
fn hostile_sorted_defs_covering_len_refused() {
    run_case("inflated included_fields length must be refused", || {
        let load = defs_loader();
        let (bytes, seed) = produce_defs_seed();
        let mut damaged = bytes.clone();
        // Control: the included_fields length is where the encoder puts it.
        assert_eq!(
            damaged[INCLUDED_LEN_AT],
            1,
            "included_fields length not where the encoder puts it; input {}",
            hex_head(&damaged)
        );
        damaged[INCLUDED_LEN_AT] = 0x7f;
        let damaged_hex = hex_head(&damaged);
        let window = Window::start();
        let result = load(&damaged);
        let used = window.finish();
        assert!(
            used <= MAX_DEFS_ALLOC_BYTES,
            "inflated incl len allocated {used} B"
        );
        assert!(
            matches!(result, Err(DbError::Codec(_))),
            "inflated included_fields length must be refused with DbError::Codec, \
                 input {damaged_hex}"
        );
        // Fixture check kept green: the UNDAMAGED seed still decodes with
        // its covering projection intact.
        let ok = load(&bytes).expect("undamaged seed decodes");
        assert_eq!(ok, seed);
    });
}
