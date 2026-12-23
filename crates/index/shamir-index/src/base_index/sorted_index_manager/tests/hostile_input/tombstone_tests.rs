//! Hostile-input tests for the sorted index manager tombstone loaders
//! `ddl.rs::load_dropping_sorted` (`system:sidx_drop`) and
//! `ddl.rs::load_renaming_sorted` (`system:sidx_ren`), plus their two
//! trailing-byte strict refusal tests. Split from the former monolithic
//! `hostile_input.rs`; shared helpers live in `super::support`.

use super::support::*;
use crate::durable_family::{FAMILY_SORTED_DROP, FAMILY_SORTED_RENAME};

// --- // ddl.rs::load_dropping_sorted (system:sidx_drop, Vec<u64>) ---

#[test]
fn hostile_sorted_drop_accepted_seed_roundtrip() {
    run_case("sorted drop accepted-seed control roundtrip", || {
        let (bytes, value) = produce_drop_seed();
        assert_seed_roundtrip(
            "sorted drop",
            &drop_loader(),
            FAMILY_SORTED_DROP,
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
            FAMILY_SORTED_DROP,
            &bytes,
            value.clone(),
            MAX_TOMBSTONE_ALLOC_BYTES,
        );
        // Small seed: full stride (no stride cap needed below 512 B).
        run_mutation_matrix(
            "sorted drop replacement",
            &load,
            FAMILY_SORTED_DROP,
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
        // The declared count is the first payload byte (control asserted).
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES],
            1,
            "producer must declare one entry; input {}",
            hex_head(&bytes)
        );
        for len in [2u64, u32::MAX as u64, u64::MAX] {
            let mutated = set_declared_count(&bytes, len);
            assert_codec_refusal(
                "sorted drop",
                &format!("declared vec len {len}"),
                &mutated,
                load(&mutated),
            );
        }
        assert_random_and_bomb("sorted drop", &load, FAMILY_SORTED_DROP, 96);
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
            // Hostile overwrite: the family magic is destroyed, a guaranteed
            // typed refusal that does not depend on any payload detail.
            let mut hostile = bytes.clone();
            hostile[0..4].copy_from_slice(b"BDDR");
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
            FAMILY_SORTED_RENAME,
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
            FAMILY_SORTED_RENAME,
            &bytes,
            value.clone(),
            MAX_TOMBSTONE_ALLOC_BYTES,
        );
        // Small seed: full stride.
        run_mutation_matrix(
            "sorted ren replacement",
            &load,
            FAMILY_SORTED_RENAME,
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
        // The declared count is the first payload byte (control asserted).
        assert_eq!(
            bytes[FAMILY_HEADER_BYTES],
            1,
            "producer must declare one entry; input {}",
            hex_head(&bytes)
        );
        for len in [2u64, u32::MAX as u64, u64::MAX] {
            let mutated = set_declared_count(&bytes, len);
            assert_codec_refusal(
                "sorted ren",
                &format!("declared vec len {len}"),
                &mutated,
                load(&mutated),
            );
        }
        assert_random_and_bomb("sorted ren", &load, FAMILY_SORTED_RENAME, 128);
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
            // Hostile overwrite: the family magic is destroyed, a guaranteed
            // typed refusal.
            let mut hostile = bytes.clone();
            hostile[0..4].copy_from_slice(b"BDDR");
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
// Strict trailing-byte refusals
// ============================================================================

/// The framed decode consumes exactly one value, so `load_dropping_sorted`
/// refuses a producer seed with a nonempty trailing suffix appended.
#[test]
fn hostile_sorted_drop_trailing_bytes_refused() {
    run_case("sorted drop seed + trailing byte must be refused", || {
        let (seed_bytes, _seed) = produce_drop_seed();
        let mut input = seed_bytes.clone();
        input.push(0xa5);
        assert_eq!(input.len(), seed_bytes.len() + 1);
        assert!(input.ends_with(&[0xa5]));
        let input_hex = hex_head(&input);
        let window = Window::start();
        let result = drop_loader()(&input);
        let used = window.finish();
        assert!(
            used <= MAX_TOMBSTONE_ALLOC_BYTES,
            "trailing byte allocated {used} B"
        );
        assert!(
            matches!(result, Err(DbError::Codec(_))),
            "trailing byte must be refused with DbError::Codec, input {input_hex}"
        );
    });
}

/// Same trailing-byte refusal for `load_renaming_sorted`: a producer seed with
/// a nonempty trailing suffix is refused.
#[test]
fn hostile_sorted_ren_trailing_bytes_refused() {
    run_case("sorted ren seed + trailing byte must be refused", || {
        let (seed_bytes, _seed) = produce_ren_seed();
        let mut input = seed_bytes.clone();
        input.push(0xa5);
        assert_eq!(input.len(), seed_bytes.len() + 1);
        assert!(input.ends_with(&[0xa5]));
        let input_hex = hex_head(&input);
        let window = Window::start();
        let result = ren_loader()(&input);
        let used = window.finish();
        assert!(
            used <= MAX_TOMBSTONE_ALLOC_BYTES,
            "trailing byte allocated {used} B"
        );
        assert!(
            matches!(result, Err(DbError::Codec(_))),
            "trailing byte must be refused with DbError::Codec, input {input_hex}"
        );
    });
}
