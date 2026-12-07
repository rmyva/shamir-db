//! Hostile-input tests for `inner.rs::load` (defs blob, three-tier decode),
//! plus the three defs red oracles. Split from the former monolithic
//! `hostile_input.rs`; shared helpers live in `super::support`.

use super::support::*;

// --- // inner.rs::load (defs blob, three-tier decode) ---

/// Encoder layout controls for the 69-byte covering-def seed: vec len at
/// 0..8, name at 8..16, field_path len at 16..24, included_fields len at
/// 32..40, ready_at_version at 57..65, state tag at 65..69 (u32 LE,
/// Building = 1). Asserted here so every rewrite below sits where the
/// ENCODER puts the field.
#[test]
fn hostile_sorted_defs_accepted_seed_roundtrip() {
    run_case("sorted defs accepted-seed control roundtrip", || {
        let (bytes, value) = produce_defs_seed();
        assert_eq!(u64::from_le_bytes(bytes[0..8].try_into().expect("hdr")), 1);
        assert_eq!(
            u64::from_le_bytes(bytes[16..24].try_into().expect("path len")),
            1
        );
        assert_eq!(
            u64::from_le_bytes(bytes[32..40].try_into().expect("incl len")),
            1
        );
        assert_eq!(
            u64::from_le_bytes(bytes[57..65].try_into().expect("ready")),
            7
        );
        assert_eq!(
            u32::from_le_bytes(bytes[65..69].try_into().expect("state tag")),
            1,
            "Building tag not where the encoder puts it"
        );
        assert_seed_roundtrip(
            "sorted defs",
            &defs_loader(),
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
    run_case(
        "sorted defs every proper prefix: refusal or stable legacy lift",
        || {
            let (bytes, value) = produce_defs_seed();
            let load = defs_loader();
            // The legacy fallback tiers legitimately accept prefixes that fully
            // contain an older tier's shape (V1 needs 32 B, NoState 57 B of the
            // 69-byte record) — each acceptance is asserted to differ from the
            // seed and to be stable under re-encode, never discarded.
            run_prefix_cases("sorted defs", &load, &bytes, value, MAX_DEFS_ALLOC_BYTES);
        },
    );
}

#[test]
fn hostile_sorted_defs_single_byte_replacements() {
    run_case("sorted defs single-byte replacement matrix", || {
        let (bytes, value) = produce_defs_seed();
        let load = defs_loader();
        // Stride 2 on the 69-byte seed keeps the per-case manager build
        // inside the ~5 s budget while covering every second offset for all
        // four replacement bytes.
        run_mutation_matrix(
            "sorted defs replacement",
            &load,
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
            // Real vec header (bytes 0..8): one above what the input supports
            // (the producer seed holds ONE definition, but the valid trailing
            // handling of the header=2 blob makes bincode consume a SECOND
            // definition from the existing bytes — so 2 is a valid decode and
            // not above the buffer; the first attack is len+1, verified to
            // exceed the producer count of 1).
            let attack = u64::try_from(bytes.len())
                .expect("input length fits u64")
                .checked_add(1)
                .expect("input length + 1 fits u64");
            assert!(attack > 1, "attack must exceed the producer def count");
            for len in [attack, u32::MAX as u64, u64::MAX] {
                let mutated = set_u64(&bytes, 0, len);
                assert_codec_refusal(
                    "sorted defs",
                    &format!("declared vec len {len}"),
                    &mutated,
                    load(&mutated),
                );
            }
            // Inflated field_path length (bytes 16..24 per the encoder layout,
            // asserted in the roundtrip control) — every tier reads it, so all
            // three must refuse.
            let mutated = set_u64(&bytes, 16, u64::MAX);
            assert_codec_refusal(
                "sorted defs",
                "declared field_path len u64::MAX",
                &mutated,
                load(&mutated),
            );
            // Inflated lengths INSIDE included_fields (bytes 32..48) are NOT
            // asserted here: the V1 tier ignores everything from byte 32 on and
            // silently DROPS the covering projection — see the RED ORACLE
            // `red_hostile_sorted_defs_covering_len_v1_fallback_drops_included`.
        },
    );
}

#[test]
fn hostile_sorted_defs_random_and_nesting_payloads() {
    run_case("sorted defs pseudo-random and nesting payloads", || {
        let load = defs_loader();
        assert_random_and_bomb("sorted defs", &load, 96);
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
            // Hostile overwrite (inflated vec header, u64::MAX at bytes 0..8 per
            // the encoder layout): refused by ALL three tiers.
            let hostile = set_u64(&bytes, 0, u64::MAX);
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

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// `bincode::deserialize` (1.3.3, `bincode-1.3.3/src/lib.rs:177-184`) calls
/// `.allow_trailing_bytes()`, so the three-tier defs decode
/// (`inner.rs:673-702`) accepts a producer seed with a nonempty trailing
/// suffix appended, silently ignoring the suffix. Desired strict
/// full-consumption oracle: a typed refusal; acceptance is the finding.
#[test]
fn red_hostile_sorted_defs_trailing_bytes_accepted() {
    run_case(
        "red oracle: sorted defs seed + trailing byte must be refused",
        || {
            let (seed_bytes, seed) = produce_defs_seed();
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
                "red oracle allocated {used} B"
            );
            red_trailing_refusal("sorted defs", "inner.rs:673-702", &input_hex, result, &seed);
        },
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// A damaged CURRENT record — the `IndexState` enum tag (u32 LE at bytes
/// 65..69 of the encoder layout, asserted in the control) replaced by the
/// invalid ordinal 3 — fails the tier-1 decode, but the
/// `SortedIndexDefinitionNoState` tier (inner.rs:676-690) reads only the
/// first four fields and ignores the rest (bincode
/// `.allow_trailing_bytes()`), silently LIFTING the damaged `Building`
/// index to `state = Ready` so the planner serves an index whose durable
/// record says Building. Desired oracle: a typed refusal;
/// acceptance-with-reinterpretation is the finding.
#[test]
fn red_hostile_sorted_defs_damaged_state_tag_fallback_accepted() {
    run_case(
        "red oracle: damaged state tag must be refused, not lifted to Ready",
        || {
            let load = defs_loader();
            let (bytes, seed) = produce_defs_seed();
            let mut damaged = bytes.clone();
            // Control: the state tag is exactly where the encoder puts it.
            assert_eq!(
                u32::from_le_bytes(damaged[65..69].try_into().expect("tag")),
                1,
                "Building tag not where the encoder puts it"
            );
            damaged[65..69].copy_from_slice(&3u32.to_le_bytes());
            let damaged_hex = hex_head(&damaged);
            let window = Window::start();
            let result = load(&damaged);
            let used = window.finish();
            assert!(
                used <= MAX_DEFS_ALLOC_BYTES,
                "red oracle allocated {used} B"
            );
            match result {
                Err(DbError::Codec(_)) => {}
                Err(other) => {
                    panic!("red oracle: non-Codec error {other}, input {damaged_hex}")
                }
                Ok(value) => red_finding(
                    |v| {
                        // Confirm the acceptance is the producer def with its
                        // persisted fields intact but state lifted to Ready —
                        // a DIFFERENT value than the producer wrote.
                        assert_eq!(v.len(), 1, "expected the single seed def");
                        let d = &v[0];
                        assert_eq!(d.name_interned, seed[0].name_interned);
                        assert_eq!(d.field_path, seed[0].field_path);
                        assert_eq!(d.included_fields, seed[0].included_fields);
                        assert_eq!(d.ready_at_version, seed[0].ready_at_version);
                        assert_eq!(d.state, IndexState::Ready);
                        assert_ne!(v, &seed[..], "fallback must change the value");
                    },
                    "damaged Building record accepted as Ready via the NoState fallback",
                    "inner.rs:676-690",
                    &damaged_hex,
                    &value,
                ),
            }
        },
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// An inflated `included_fields` length (u64::MAX rewritten into the REAL
/// header field at bytes 32..40 of the encoder layout, asserted in the
/// control) fails the tier-1 and tier-2 decodes but is silently accepted by
/// the `SortedIndexDefinitionV1` tier (inner.rs:692-698), which reads only
/// `name_interned` + `field_path` and IGNORES the rest — a damaged covering
/// index reloads with its covering projection silently DROPPED
/// (`included_fields = []`). Acceptance that discards persisted fields is
/// the finding.
#[test]
fn red_hostile_sorted_defs_covering_len_v1_fallback_drops_included() {
    run_case(
        "red oracle: inflated included_fields length must be refused, not V1-dropped",
        || {
            let load = defs_loader();
            let (bytes, seed) = produce_defs_seed();
            let mut damaged = bytes.clone();
            // Control: the included_fields length is where the encoder puts it.
            assert_eq!(
                u64::from_le_bytes(damaged[32..40].try_into().expect("incl len")),
                1,
                "included_fields length not where the encoder puts it"
            );
            damaged[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
            let damaged_hex = hex_head(&damaged);
            let window = Window::start();
            let result = load(&damaged);
            let used = window.finish();
            assert!(
                used <= MAX_DEFS_ALLOC_BYTES,
                "red oracle allocated {used} B"
            );
            match result {
                Err(DbError::Codec(_)) => {}
                Err(other) => {
                    panic!("red oracle: non-Codec error {other}, input {damaged_hex}")
                }
                Ok(value) => red_finding(
                    |v| {
                        assert_eq!(v.len(), 1, "expected the single seed def");
                        let d = &v[0];
                        assert_eq!(d.name_interned, seed[0].name_interned);
                        assert_eq!(d.field_path, seed[0].field_path);
                        assert!(
                            d.included_fields.is_empty(),
                            "V1 fallback must not invent included fields"
                        );
                        assert_ne!(v, &seed[..], "fallback must change the value");
                    },
                    "covering projection silently dropped via the V1 fallback",
                    "inner.rs:692-698",
                    &damaged_hex,
                    &value,
                ),
            }
        },
    );
}
