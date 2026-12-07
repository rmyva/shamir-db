//! Hostile-input tests for the sorted index manager tombstone loaders
//! `ddl.rs::load_dropping_sorted` (`system:sidx_drop`) and
//! `ddl.rs::load_renaming_sorted` (`system:sidx_ren`), plus their two
//! trailing-byte red oracles. Split from the former monolithic
//! `hostile_input.rs`; shared helpers live in `super::support`.

use super::support::*;

// --- // ddl.rs::load_dropping_sorted (system:sidx_drop, Vec<u64>) ---

#[test]
fn hostile_sorted_drop_accepted_seed_roundtrip() {
    run_case("sorted drop accepted-seed control roundtrip", || {
        let (bytes, value) = produce_drop_seed();
        assert_seed_roundtrip(
            "sorted drop",
            &drop_loader(),
            &bytes,
            &value,
            MAX_TOMBSTONE_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_drop_empty_and_prefixes() {
    run_case("sorted drop empty bytes and every proper prefix", || {
        let load = drop_loader();
        // Empty stored value is documented Ok(empty) (ddl.rs is_empty).
        assert!(
            load(&[]).expect("empty bytes").is_empty(),
            "empty bytes must decode to an empty list"
        );
        let (bytes, value) = produce_drop_seed();
        run_prefix_cases(
            "sorted drop",
            &load,
            &bytes,
            value.clone(),
            MAX_TOMBSTONE_ALLOC_BYTES,
        );
        // 9-byte seed: full stride (no stride cap needed below 512 B).
        run_mutation_matrix(
            "sorted drop replacement",
            &load,
            &value,
            &bytes,
            1,
            MAX_TOMBSTONE_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_drop_inflated_random_nesting() {
    run_case("sorted drop inflated lengths, random payloads", || {
        let (bytes, _) = produce_drop_seed();
        let load = drop_loader();
        // Real header: bytes 0..8 are bincode's u64 length of the vec.
        for len in [2u64, u32::MAX as u64, u64::MAX] {
            let mutated = set_u64(&bytes, 0, len);
            assert_codec_refusal(
                "sorted drop",
                &format!("declared vec len {len}"),
                &mutated,
                load(&mutated),
            );
        }
        assert_random_and_bomb("sorted drop", &load, 96);
    });
}

#[test]
fn hostile_sorted_drop_refusal_preserves_state() {
    run_case(
        "sorted drop refusal keeps tombstone and manager usable",
        || {
            let (bytes, value) = produce_drop_seed();
            let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
            let manager =
                block_on(SortedIndexManager::new(Arc::clone(&info_store))).expect("fresh manager");
            block_on(info_store.set(drop_key(), Bytes::from(bytes.clone())))
                .expect("seed store set");
            // Valid control on the SAME manager instance.
            let ok = block_on(manager.load_dropping_sorted()).expect("valid control");
            assert_eq!(ok, value);
            // Hostile overwrite (inflated vec header, u64::MAX at bytes 0..8 per
            // the encoder layout): a guaranteed typed refusal, so the state
            // check does not depend on any fallback acceptance.
            let hostile = set_u64(&bytes, 0, u64::MAX);
            block_on(info_store.set(drop_key(), Bytes::from(hostile.clone())))
                .expect("tamper stored value");
            let err = block_on(manager.load_dropping_sorted())
                .expect_err("tampered tombstone must refuse");
            assert!(
                matches!(err, DbError::Codec(_)),
                "expected DbError::Codec, got {err}"
            );
            // Observable state: raw record unchanged after the hostile read, and
            // a valid record still decodes on the same instance afterwards.
            let after = block_on(info_store.get(drop_key())).expect("record still present");
            assert_eq!(
                after.as_ref(),
                hostile.as_slice(),
                "load mutated or deleted the stored tombstone"
            );
            block_on(info_store.set(drop_key(), Bytes::from(bytes))).expect("restore");
            let back = block_on(manager.load_dropping_sorted()).expect("restored decode");
            assert_eq!(back, value, "same instance no longer decodes valid input");
        },
    );
}

// --- // ddl.rs::load_renaming_sorted (system:sidx_ren, Vec<(u64, u64)>) ---

#[test]
fn hostile_sorted_ren_accepted_seed_roundtrip() {
    run_case("sorted ren accepted-seed control roundtrip", || {
        let (bytes, value) = produce_ren_seed();
        assert_seed_roundtrip(
            "sorted ren",
            &ren_loader(),
            &bytes,
            &value,
            MAX_TOMBSTONE_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_ren_empty_and_prefixes() {
    run_case("sorted ren empty bytes and every proper prefix", || {
        let load = ren_loader();
        assert!(
            load(&[]).expect("empty bytes").is_empty(),
            "empty bytes must decode to an empty list"
        );
        let (bytes, value) = produce_ren_seed();
        run_prefix_cases(
            "sorted ren",
            &load,
            &bytes,
            value.clone(),
            MAX_TOMBSTONE_ALLOC_BYTES,
        );
        // 17-byte seed: full stride.
        run_mutation_matrix(
            "sorted ren replacement",
            &load,
            &value,
            &bytes,
            1,
            MAX_TOMBSTONE_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_ren_inflated_random_nesting() {
    run_case("sorted ren inflated lengths, random payloads", || {
        let (bytes, _) = produce_ren_seed();
        let load = ren_loader();
        // Real header: bytes 0..8 are bincode's u64 length of the vec.
        for len in [2u64, u32::MAX as u64, u64::MAX] {
            let mutated = set_u64(&bytes, 0, len);
            assert_codec_refusal(
                "sorted ren",
                &format!("declared vec len {len}"),
                &mutated,
                load(&mutated),
            );
        }
        assert_random_and_bomb("sorted ren", &load, 128);
    });
}

#[test]
fn hostile_sorted_ren_refusal_preserves_state() {
    run_case(
        "sorted ren refusal keeps tombstone and manager usable",
        || {
            let (bytes, value) = produce_ren_seed();
            let info_store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
            let manager =
                block_on(SortedIndexManager::new(Arc::clone(&info_store))).expect("fresh manager");
            block_on(info_store.set(ren_key(), Bytes::from(bytes.clone())))
                .expect("seed store set");
            // Valid control on the SAME manager instance.
            let ok = block_on(manager.load_renaming_sorted()).expect("valid control");
            assert_eq!(ok, value);
            // Hostile overwrite (inflated vec header, u64::MAX at bytes 0..8):
            // a guaranteed typed refusal.
            let hostile = set_u64(&bytes, 0, u64::MAX);
            block_on(info_store.set(ren_key(), Bytes::from(hostile.clone())))
                .expect("tamper stored value");
            let err = block_on(manager.load_renaming_sorted())
                .expect_err("tampered tombstone must refuse");
            assert!(
                matches!(err, DbError::Codec(_)),
                "expected DbError::Codec, got {err}"
            );
            let after = block_on(info_store.get(ren_key())).expect("record still present");
            assert_eq!(
                after.as_ref(),
                hostile.as_slice(),
                "load mutated or deleted the stored tombstone"
            );
            block_on(info_store.set(ren_key(), Bytes::from(bytes))).expect("restore");
            let back = block_on(manager.load_renaming_sorted()).expect("restored decode");
            assert_eq!(back, value, "same instance no longer decodes valid input");
        },
    );
}

// ============================================================================
// RED ORACLES (suspected production defects, kept red on purpose) — live
// tests: each passes only via the finding `panic!` branch
// (Err(DbError::Codec(_)) => return) and goes GREEN once the parser
// refuses these inputs. Each is a single standalone case, never inside a
// green matrix.
// ============================================================================

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// `bincode::deserialize` (1.3.3, `bincode-1.3.3/src/lib.rs:177-184`) calls
/// `.allow_trailing_bytes()`, so `load_dropping_sorted` (`ddl.rs:80`)
/// accepts a producer seed with a nonempty trailing suffix appended,
/// silently ignoring the suffix. Desired strict oracle: a typed refusal;
/// acceptance is the finding.
#[test]
fn red_hostile_sorted_drop_trailing_bytes_accepted() {
    run_case(
        "red oracle: sorted drop seed + trailing byte must be refused",
        || {
            let (seed_bytes, seed) = produce_drop_seed();
            let mut input = seed_bytes.clone();
            input.push(0xa5);
            assert_eq!(input.len(), seed_bytes.len() + 1);
            let input_hex = hex_head(&input);
            let window = Window::start();
            let result = drop_loader()(&input);
            let used = window.finish();
            assert!(
                used <= MAX_TOMBSTONE_ALLOC_BYTES,
                "red oracle allocated {used} B"
            );
            red_trailing_refusal("sorted drop", "ddl.rs:80", &input_hex, result, &seed);
        },
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// Same bincode 1.3.3 `.allow_trailing_bytes()` leniency for
/// `load_renaming_sorted` (`ddl.rs:560`): a producer seed with a nonempty
/// trailing suffix is accepted with the suffix silently ignored. Desired
/// strict oracle: a typed refusal; acceptance is the finding.
#[test]
fn red_hostile_sorted_ren_trailing_bytes_accepted() {
    run_case(
        "red oracle: sorted ren seed + trailing byte must be refused",
        || {
            let (seed_bytes, seed) = produce_ren_seed();
            let mut input = seed_bytes.clone();
            input.push(0xa5);
            assert_eq!(input.len(), seed_bytes.len() + 1);
            let input_hex = hex_head(&input);
            let window = Window::start();
            let result = ren_loader()(&input);
            let used = window.finish();
            assert!(
                used <= MAX_TOMBSTONE_ALLOC_BYTES,
                "red oracle allocated {used} B"
            );
            red_trailing_refusal("sorted ren", "ddl.rs:560", &input_hex, result, &seed);
        },
    );
}
