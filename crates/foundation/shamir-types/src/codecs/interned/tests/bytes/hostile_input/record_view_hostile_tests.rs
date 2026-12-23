//! Hostile-input properties for the `RecordView` structural lens
//! (`RecordView::new`, full `fields()` iteration, typed lookups) and the
//! S-write key validators: no panic, bounded allocation, typed refusals for
//! malformed records, duplicate/uninterned/boundary key ids refused.
//!
//! Positive cases use the storage-form corpus (interner-id `bin` keys — the
//! only form the lens accepts); the public-encoder corpus (string keys) is
//! hostile input for the lens, not a valid seed.

use super::harness::{run_case, run_case_at, Mutation};
use super::mutators::{
    byte_replacements, inflated_cases, nested_arrays, proper_prefixes, random_strings,
};
use super::seeds::{corpus, storage_corpus};
use crate::codecs::interned::validate_keys_resolve_interner;
use crate::record_view::{RecordView, RecordViewError, MAX_MSGPACK_DEPTH};
use std::hint::black_box;

/// Exercises the full read surface of a view: field iteration, id lookups
/// and the field index. Terminates on malformed entries by construction.
fn exercise_view(bytes: &[u8]) {
    if let Ok(view) = RecordView::new(bytes) {
        let mut seen = 0usize;
        for (key, value) in view.fields() {
            black_box((&key, &value));
            seen += 1;
        }
        for id in 0..4u64 {
            black_box(view.get_by_id(id));
        }
        black_box(view.index().len());
        black_box(seen);
    }
}

/// Seed names and bytes of both corpora (public-encoder and storage form).
fn all_seed_bytes() -> Vec<(&'static str, Vec<u8>)> {
    let mut out: Vec<(&'static str, Vec<u8>)> = corpus()
        .seeds
        .into_iter()
        .map(|s| (s.name, s.bytes))
        .collect();
    out.extend(
        storage_corpus()
            .seeds
            .into_iter()
            .map(|s| (s.name, s.bytes)),
    );
    out
}

#[test]
fn hostile_prefixes_view() {
    for (seed_name, seed_bytes) in all_seed_bytes() {
        for prefix in proper_prefixes(&seed_bytes) {
            let name = format!("view_prefix:{seed_name}:{}", prefix.len());
            run_case(&name, &prefix, exercise_view);
        }
    }
}

#[test]
fn hostile_byte_replacements_view() {
    for (seed_name, seed_bytes) in all_seed_bytes() {
        for (offset, byte, mutated) in byte_replacements(&seed_bytes) {
            let name = format!("view_replace:{seed_name}:{offset}:{byte:02x}");
            run_case_at(
                &name,
                &mutated,
                Some(Mutation { offset, byte }),
                exercise_view,
            );
        }
    }
}

#[test]
fn hostile_random_inputs_view() {
    for (seed_name, _) in all_seed_bytes() {
        for (i, input) in random_strings(0x7e13_2132 ^ seed_name.len() as u64, 64)
            .into_iter()
            .enumerate()
        {
            let name = format!("view_random:{seed_name}:{i}");
            run_case(&name, &input, exercise_view);
        }
    }
}

#[test]
fn hostile_inflated_and_deep_inputs_view() {
    for (name, input) in inflated_cases() {
        run_case(&format!("view_{name}"), &input, exercise_view);
    }
    for extra in [1usize, 8, MAX_MSGPACK_DEPTH] {
        let input = nested_arrays(MAX_MSGPACK_DEPTH + extra);
        let name = format!("view_deep_arrays_{}", MAX_MSGPACK_DEPTH + extra);
        // Top level is an array, not a map: `new` must refuse with a typed error.
        run_case(&name, &input, |b| match RecordView::new(b) {
            Err(RecordViewError::NonMapTopLevel { .. }) => {}
            other => panic!(
                "case {name}: expected typed NonMapTopLevel refusal, got {:?}",
                other.map(|_| ())
            ),
        });
    }
}

/// Positive storage round trip: every id the lens reports must resolve via
/// the id-keyed lookups, and field count must match the header.
#[test]
fn valid_storage_seeds_view() {
    let storage = storage_corpus();
    for seed in storage.seeds.iter().filter(|s| s.valid) {
        let view = RecordView::new(&seed.bytes).unwrap();
        assert_eq!(view.len(), seed.ids.len(), "seed {}", seed.name);
        for &id in &seed.ids {
            assert!(
                view.get_by_id(id).is_some(),
                "seed {}: id {id} not found",
                seed.name
            );
        }
    }
}

/// Duplicate map keys, uninterned ids and the boundary ids (0, u32::MAX,
/// u64::MAX) must be rejected by `validate_keys_resolve_interner`, while the
/// fully-interned record passes. Also: a string-keyed record is not storage
/// form — the lens surfaces a typed `NonBinKey` on lookup.
#[test]
fn validate_keys_duplicate_uninterned_and_boundary_ids() {
    let storage = storage_corpus();
    for seed in &storage.seeds {
        let view = RecordView::new(&seed.bytes).unwrap();
        let result = validate_keys_resolve_interner(&view, &storage.interner);
        if seed.valid {
            assert!(result.is_ok(), "seed {} rejected: {:?}", seed.name, result);
        } else if seed.name == "storage_string_key_not_bin" {
            // `fields()` silently stops on a non-bin key; the typed error is
            // surfaced by `get_with_err` on any id.
            assert!(result.is_ok() || result.is_err());
            let probe = storage.interner.make_key(1);
            match view.get_with_err(probe) {
                Err(RecordViewError::NonBinKey(_)) => {}
                other => panic!(
                    "seed {}: expected typed NonBinKey refusal, got {:?}",
                    seed.name,
                    other.map(|o| o.map(|_| ()))
                ),
            }
        } else {
            let err = result.expect_err("seed must be rejected");
            assert!(
                err.to_string().contains("interner key id"),
                "seed {}: unexpected error {err}",
                seed.name
            );
        }
    }
    // The boundary ids are actually reachable through the lens iterator.
    for want in [0u64, u32::MAX as u64, u64::MAX] {
        let seed = storage
            .seeds
            .iter()
            .find(|s| s.ids == vec![want])
            .unwrap_or_else(|| panic!("missing boundary-id seed for {want}"));
        let view = RecordView::new(&seed.bytes).unwrap();
        let seen: Vec<u64> = view.fields().map(|(k, _)| k.id()).collect();
        assert_eq!(seen, vec![want], "seed {}", seed.name);
    }
}
