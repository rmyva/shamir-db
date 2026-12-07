//! Hostile-input cases for `meta::repl::receipt` (`decode_receipt`):
//! producer-made seed controls, prefix/replacement/inflation/random
//! mutations, allocation behavior, post-refusal state.
//!
//! Cap notes observed in production code: `MAX_RECEIPT_EVENTS` /
//! `MAX_RECEIPT_OPS` (receipt.rs:22-24) are checked in `validate`
//! (receipt.rs:145-185) AFTER bincode decode; `MAX_RECEIPT_BYTES`
//! (receipt.rs:28) is NOT enforced anywhere in this codec — the caller
//! `load_outstanding_receipt` (receipt.rs:272-277) reads store bytes with
//! no byte cap and must enforce it (or the storage layer must).
//!
//! Allocation bound derivation: serde's Vec visitor reserves at most
//! `min(declared_len, 1 MiB / size_of::<T>())` per vector (serde 1.0.229
//! `cautious` cap), and bincode 1.3.3 hands it the exact declared length;
//! subsequent geometric growth sums to <2x the final size. With two full
//! streams (decode plus the strict re-encode) the conservative ceiling is
//! `4 * encoded_len` plus one 1 MiB reservation per relevant vector plus a
//! fixed error-string allowance.

use crate::meta::repl::bookmark_v3::receipt_pointer_resolves;
use crate::meta::repl::receipt::{load_outstanding_receipt, receipt_key};
use crate::meta::repl::tests::hostile_input::mutations::{
    byte_replacements, first_diff_offset, proper_prefixes, random_strings, rewrite_le,
};
use crate::meta::repl::tests::hostile_input::prng::SEED_RECEIPT;
use crate::meta::repl::tests::hostile_input::watchdog::{
    allocated_bytes, case_fail, large_allocation_count, run_case,
};
use crate::meta::repl::{
    decode_receipt, encode_receipt, receipt_id, ReceiptOp, ReceiptPhase, ReceiptVersionMapping,
    ReplicationReceipt, MAX_RECEIPT_EVENTS, MAX_RECEIPT_OPS,
};
use crate::meta::{MetaEnvelope, ENVELOPE_MAGIC, ENVELOPE_VERSION};
use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use std::sync::Arc;
use std::time::Duration;

fn seed_receipt() -> ReplicationReceipt {
    ReplicationReceipt {
        lineage_id: [3; 16],
        upstream_epoch: 7,
        predecessor_bookmark: 40,
        upstream_start: 41,
        upstream_end: 43,
        mapping: vec![ReceiptVersionMapping {
            upstream_version: 41,
            local_version: 101,
        }],
        ops: vec![ReceiptOp {
            table: "users".into(),
            key: vec![1, 2, 3],
            value: Some(vec![9, 8]),
        }],
        ops_per_event: vec![1],
        bindings: Vec::new(),
        downstream_events: vec![vec![1; 8]],
        timestamps: Vec::new(),
        counters: Vec::new(),
        phase: ReceiptPhase::Prepared,
    }
}

/// Producer: the crate's own encoder with a FIXED envelope timestamp so two
/// encodes of the same receipt are byte-identical (canonical bytes).
fn envelope_of(receipt: &ReplicationReceipt) -> Vec<u8> {
    MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 0,
        payload: (2u16, receipt.clone()),
    }
    .encode()
    .expect("envelope encode")
}

fn refused(name: &str, offset: usize, byte: u8, input: &[u8], got: &DbError) -> ! {
    case_fail(
        name,
        offset,
        byte,
        input,
        &format!("expected typed refusal, got {got:?}"),
    )
}

#[test]
fn accepted_seed_control_and_canonical_bytes() {
    let receipt = seed_receipt();
    let id = receipt_id(&receipt);
    let encoded = encode_receipt(&receipt).expect("encode");
    let case_input = encoded.clone();
    run_case("receipt:control", &case_input, move || {
        let decoded = decode_receipt(&id, &encoded).expect("decode of own encode");
        assert_eq!(decoded, receipt, "decode(encode(x)) != x");
        let canonical_a = envelope_of(&decoded);
        let canonical_b = envelope_of(&decoded);
        assert_eq!(canonical_a, canonical_b, "encoder not canonical");
        let recanonical = decode_receipt(&id, &canonical_a).expect("decode canonical");
        assert_eq!(recanonical, receipt);
    });
}

#[test]
fn every_proper_prefix_is_refused() {
    let receipt = seed_receipt();
    let id = receipt_id(&receipt);
    let encoded = envelope_of(&receipt);
    for (end, prefix) in proper_prefixes(&encoded) {
        let name = "receipt:prefix";
        let case_name = name.to_owned();
        let case_input = prefix.clone();
        run_case(name, &case_input, move || {
            match decode_receipt(&id, &prefix) {
                Ok(_) => case_fail(&case_name, end, 0, &prefix, "truncated record decoded"),
                Err(DbError::Storage(_)) => {}
                Err(other) => refused(&case_name, end, 0, &prefix, &other),
            }
        });
    }
}

#[test]
fn single_byte_replacements_refuse_or_reproduce_seed() {
    let receipt = seed_receipt();
    let id = receipt_id(&receipt);
    let encoded = envelope_of(&receipt);
    for (offset, byte, mutated) in byte_replacements(&encoded, 1) {
        let name = "receipt:replace";
        let receipt = receipt.clone();
        let case_name = name.to_owned();
        let case_input = mutated.clone();
        run_case(name, &case_input, move || {
            match decode_receipt(&id, &mutated) {
                // The receipt id binds the payload: any payload flip must be
                // refused; only envelope metadata flips may decode, and then
                // only to the exact seed value.
                Ok(decoded) if decoded == receipt => {}
                Ok(_) => case_fail(
                    &case_name,
                    offset,
                    byte,
                    &mutated,
                    "silently decoded to a DIFFERENT value",
                ),
                Err(DbError::Storage(_)) => {}
                Err(other) => refused(&case_name, offset, byte, &mutated, &other),
            }
        });
    }
}

#[test]
fn declared_counts_above_policy_are_refused() {
    // Structural: MAX_RECEIPT_EVENTS + 1 mapping entries (receipt.rs:149-157).
    let mut receipt = seed_receipt();
    receipt.mapping = vec![
        ReceiptVersionMapping {
            upstream_version: 1,
            local_version: 1,
        };
        MAX_RECEIPT_EVENTS + 1
    ];
    receipt.ops_per_event = vec![0; MAX_RECEIPT_EVENTS + 1];
    receipt.ops = Vec::new();
    let bytes = envelope_of(&receipt);
    let id = receipt_id(&receipt);
    let case_input = bytes.clone();
    run_case(
        "receipt:counts:events-over-policy",
        &case_input,
        move || {
            let spent = allocated_bytes();
            let element_allocs = large_allocation_count();
            match decode_receipt(&id, &bytes) {
                Ok(_) => case_fail("receipt:counts:events-over-policy", 0, 0, &bytes, "decoded"),
                Err(DbError::Storage(message)) => {
                    assert!(
                        message.contains("structural size bounds"),
                        "wrong refusal: {message}"
                    );
                }
                Err(other) => refused("receipt:counts:events-over-policy", 0, 0, &bytes, &other),
            }
            // RED ORACLE (suspected production defect, kept red on purpose):
            // decode allocates vector element buffers proportional to the
            // declared vector counts before the policy check in `validate`
            // (deserialize at receipt.rs:211, validate later), so large
            // (>4 KiB) reservations are expected here.
            assert_eq!(
            large_allocation_count() - element_allocs,
            0,
            "event policy refusal allocated event element buffers before validation (receipt.rs:211,244)"
        );
            // Bounded either way: serde's initial reserves are capped at
            // 1 MiB per vector and geometric growth stays under 2x the
            // final size, for both the decode and the strict re-encode.
            assert!(
                allocated_bytes() - spent <= 4 * bytes.len() as u64 + 8 * 1_048_576 + 64 * 1024,
                "refusal allocated far beyond the derived bound"
            );
        },
    );

    // Combined event bound (receipt.rs:158-166): 2049 + 2049 = 4098 > 4096,
    // with each vector still inside the structural cap.
    let mut receipt = seed_receipt();
    receipt.mapping = vec![
        ReceiptVersionMapping {
            upstream_version: 1,
            local_version: 1,
        };
        2049
    ];
    receipt.ops_per_event = vec![0; 2049];
    receipt.ops = Vec::new();
    receipt.downstream_events = vec![vec![0u8; 1]; 2049];
    let bytes = envelope_of(&receipt);
    let id = receipt_id(&receipt);
    let case_input = bytes.clone();
    run_case(
        "receipt:counts:combined-bound",
        &case_input,
        move || match decode_receipt(&id, &bytes) {
            Ok(_) => case_fail("receipt:counts:combined-bound", 0, 0, &bytes, "decoded"),
            Err(DbError::Storage(message)) => {
                assert!(
                    message.contains("combined event bound"),
                    "wrong refusal: {message}"
                );
            }
            Err(other) => refused("receipt:counts:combined-bound", 0, 0, &bytes, &other),
        },
    );

    // Per-op cap relation: the combined bound (4096) fires before the ops
    // cap (65536) can be reached by the structural check on its own, so the
    // ops cap is exercised via MAX_RECEIPT_OPS mapping entries (each event
    // may hold up to MAX_RECEIPT_OPS ops) with the other vectors empty.
    let mut receipt = seed_receipt();
    receipt.mapping = vec![
        ReceiptVersionMapping {
            upstream_version: 1,
            local_version: 1,
        };
        1
    ];
    let ops_over_policy = u32::try_from(MAX_RECEIPT_OPS)
        .expect("MAX_RECEIPT_OPS fits u32")
        .checked_add(1)
        .expect("MAX_RECEIPT_OPS + 1 fits u32");
    receipt.ops_per_event = vec![ops_over_policy];
    receipt.downstream_events = Vec::new();
    receipt.ops = (0..=MAX_RECEIPT_OPS)
        .map(|_| ReceiptOp {
            table: "t".into(),
            key: vec![1],
            value: None,
        })
        .collect();
    let bytes = envelope_of(&receipt);
    let id = receipt_id(&receipt);
    let case_input = bytes.clone();
    run_case("receipt:counts:ops-over-policy", &case_input, move || {
        let spent = allocated_bytes();
        let element_allocs = large_allocation_count();
        match decode_receipt(&id, &bytes) {
            Ok(_) => case_fail("receipt:counts:ops-over-policy", 0, 0, &bytes, "decoded"),
            Err(DbError::Storage(message)) => {
                assert!(
                    message.contains("structural size bounds"),
                    "wrong refusal: {message}"
                );
            }
            Err(other) => refused("receipt:counts:ops-over-policy", 0, 0, &bytes, &other),
        }
        // RED ORACLE (suspected production defect, kept red on purpose):
        // deserialize (receipt.rs:211,244) reserves op buffers before the
        // policy check in `validate` sees the declared op count.
        assert_eq!(
            large_allocation_count() - element_allocs,
            0,
            "op policy refusal allocated op element buffers before validation (receipt.rs:211,244)"
        );
        assert!(
            allocated_bytes() - spent <= 4 * bytes.len() as u64 + 8 * 1_048_576 + 64 * 1024,
            "refusal allocated far beyond the derived bound"
        );
    });
}

#[test]
fn inflated_declared_counts_are_refused_before_bounded_allocation() {
    let base = seed_receipt();
    let id = receipt_id(&base);

    // Locate the mapping-length field by parsing two real encoder outputs.
    let mut short = base.clone();
    short.mapping.clear();
    let offset = first_diff_offset(&envelope_of(&base), &envelope_of(&short))
        .expect("mapping length field not located");
    let encoded_base = envelope_of(&base);
    let remaining_bytes = encoded_base
        .len()
        .checked_sub(offset)
        .expect("mapping offset within encoded receipt");
    let one_above_buffer = u64::try_from(remaining_bytes)
        .expect("remaining receipt bytes fit u64")
        .checked_add(1)
        .expect("one-above-buffer count fits u64");
    for (label, value) in [
        ("u64-max", u64::MAX),
        ("one-above-buffer", one_above_buffer),
        ("u32-max", u32::MAX as u64),
    ] {
        let name = format!("receipt:inflate:mapping:{label}");
        let mutated = rewrite_le(&envelope_of(&base), offset, 8, value);
        let case_input = mutated.clone();
        run_case(&name, &case_input, {
            let mutated = mutated.clone();
            let name = name.clone();
            move || {
                let spent = allocated_bytes();
                match decode_receipt(&id, &mutated) {
                    Ok(_) => case_fail(&name, offset, 0, &mutated, "inflated count decoded"),
                    Err(DbError::Storage(_)) => {}
                    Err(other) => refused(&name, offset, 0, &mutated, &other),
                }
                // serde caps the single initial Vec reserve at
                // min(declared_count, 1 MiB / size_of::<T>()); the crafted
                // header keeps only the seed's actual remaining wire bytes,
                // so deserialized elements (and geometric growth) are
                // bounded by those bytes, never by the declared count.
                assert!(
                    allocated_bytes() - spent <= 4 * mutated.len() as u64 + 1_048_576 + 64 * 1024,
                    "inflated count allocated beyond the derived bound"
                );
            }
        });
    }

    // Same for the ops vector length (declared 1 -> inflated).
    let mut probe = base.clone();
    probe.ops.clear();
    probe.ops_per_event = Vec::new();
    let probe_bytes = envelope_of(&probe);
    let ops_offset =
        first_diff_offset(&envelope_of(&base), &probe_bytes).expect("ops length field not located");
    let ops_encoded = envelope_of(&base);
    let ops_remaining_bytes = ops_encoded
        .len()
        .checked_sub(ops_offset)
        .expect("ops offset within encoded receipt");
    let ops_one_above_buffer = u64::try_from(ops_remaining_bytes)
        .expect("remaining receipt bytes fit u64")
        .checked_add(1)
        .expect("one-above-buffer ops count fits u64");
    for (label, value) in [
        ("u64-max", u64::MAX),
        ("one-above-buffer", ops_one_above_buffer),
        ("u32-max", u32::MAX as u64),
    ] {
        let name = format!("receipt:inflate:ops:{label}");
        let mutated = rewrite_le(&ops_encoded, ops_offset, 8, value);
        let case_input = mutated.clone();
        run_case(&name, &case_input, {
            let mutated = mutated.clone();
            let name = name.clone();
            move || {
                let spent = allocated_bytes();
                match decode_receipt(&id, &mutated) {
                    Ok(_) => case_fail(&name, ops_offset, 0, &mutated, "inflated count decoded"),
                    Err(DbError::Storage(_)) => {}
                    Err(other) => refused(&name, ops_offset, 0, &mutated, &other),
                }
                assert!(
                    allocated_bytes() - spent <= 4 * mutated.len() as u64 + 1_048_576 + 64 * 1024,
                    "inflated ops count allocated beyond the derived bound"
                );
            }
        });
    }
}

#[test]
fn pseudo_random_inputs_refuse_typed() {
    let receipt = seed_receipt();
    let id = receipt_id(&receipt);
    for (index, input) in random_strings(SEED_RECEIPT, 48, 256)
        .into_iter()
        .enumerate()
    {
        let name = format!("receipt:random:{index}");
        let receipt = receipt.clone();
        let case_input = input.clone();
        run_case(&name, &case_input, {
            let closure_name = name.clone();
            let closure_input = input.clone();
            move || match decode_receipt(&id, &closure_input) {
                Ok(decoded) => assert_eq!(decoded, receipt, "random input decoded differently"),
                Err(DbError::Storage(_)) => {}
                Err(other) => refused(&closure_name, 0, 0, &closure_input, &other),
            }
        });
    }
}

#[test]
fn eight_mib_body_allocates_and_byte_cap_is_unenforced() {
    // 8 MiB + 1 value payload: MAX_RECEIPT_BYTES (receipt.rs:28) is NOT
    // enforced by this codec and no byte cap is enforced by the codec at
    // all — the input keeps its full serialized body and the caller
    // `load_outstanding_receipt` (receipt.rs:272-277) must enforce it.
    let mut receipt = seed_receipt();
    let body_len = 8 * 1024 * 1024 + 1;
    receipt.ops = vec![ReceiptOp {
        table: "big".into(),
        key: vec![0u8; 16],
        value: Some(vec![7u8; body_len]),
    }];
    let id = receipt_id(&receipt);
    let mut encoded = envelope_of(&receipt);
    assert!(
        encoded.len() > 8 * 1024 * 1024,
        "body not over the byte cap"
    );
    let head: Vec<u8> = encoded[..128].to_vec();
    run_case("receipt:8mib-body", &head, {
        let encoded = encoded.clone();
        move || {
            let spent = allocated_bytes();
            let decoded = decode_receipt(&id, &encoded)
                .expect("codec must decode (documents: byte cap NOT enforced)");
            assert_eq!(decoded, receipt);
            let spent = allocated_bytes() - spent;
            assert!(
                spent >= body_len as u64,
                "codec allocated less than the body"
            );
            // Conservative ceiling for this concrete seed model: two full
            // streams (decode + strict re-encode) each sum to <2x the final
            // size, the seed has up to 8 nonempty vector/string/binary
            // allocations (mapping, ops, ops_per_event, downstream_events,
            // its event bytes, ops table String, op key, op value), each
            // with a serde reserve capped at 1 MiB, plus a fixed error
            // overhead. CI observed 40,894,812 bytes, well within this.
            assert!(
                spent <= 4 * encoded.len() as u64 + 8 * 1_048_576 + 64 * 1024,
                "decode allocated beyond the derived bound: {spent}"
            );
        }
    });

    // Torn record: one appended byte must be refused as trailing
    // (strict re-encoding length check, receipt.rs:244-255).
    encoded.push(0xAA);
    run_case("receipt:8mib-trailing", &head, {
        let encoded = encoded.clone();
        move || match decode_receipt(&id, &encoded) {
            Ok(_) => case_fail(
                "receipt:8mib-trailing",
                encoded.len() - 1,
                0xAA,
                &encoded,
                "appended byte decoded",
            ),
            Err(DbError::Storage(message)) => {
                assert!(message.contains("trailing"), "wrong refusal: {message}");
            }
            Err(other) => refused(
                "receipt:8mib-trailing",
                encoded.len() - 1,
                0xAA,
                &encoded,
                &other,
            ),
        }
    });
}

#[tokio::test]
async fn refusal_leaves_store_state_unchanged() {
    let receipt = seed_receipt();
    let id = receipt_id(&receipt);
    let valid = envelope_of(&receipt);
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let key = receipt_key();
    store
        .set(key.clone(), Bytes::from(valid.clone()))
        .await
        .expect("set");
    let loaded = tokio::time::timeout(
        Duration::from_secs(2),
        load_outstanding_receipt(&store, &id),
    )
    .await
    .expect("watchdog")
    .expect("load valid")
    .expect("receipt present");
    assert_eq!(loaded, receipt);

    // Corrupt in place: typed refusal; raw bytes unchanged; the bookmark's
    // receipt pointer does NOT resolve through corrupt bytes.
    let mut corrupt = valid.clone();
    let mid = valid.len() / 2;
    corrupt[mid] ^= 0xff;
    store
        .set(key.clone(), Bytes::from(corrupt.clone()))
        .await
        .expect("set");
    let refused_result = tokio::time::timeout(
        Duration::from_secs(2),
        load_outstanding_receipt(&store, &id),
    )
    .await
    .expect("watchdog")
    .expect_err("corrupt receipt must be refused");
    assert!(
        matches!(refused_result, DbError::Storage(_)),
        "not typed: {refused_result:?}"
    );
    let stored = store.get(key.clone()).await.expect("get");
    assert_eq!(
        stored.as_ref(),
        corrupt.as_slice(),
        "store mutated by refusal"
    );
    let bookmark = crate::meta::repl::BookmarkV3 {
        fence: None,
        bookmark: 0,
        clean_through: None,
        outstanding_receipt: Some(id),
    };
    let resolves = tokio::time::timeout(
        Duration::from_secs(2),
        receipt_pointer_resolves(&store, &bookmark),
    )
    .await
    .expect("watchdog")
    .expect("pointer check");
    assert!(!resolves, "corrupt receipt resolved");

    // Repairing restores the accepted state (nothing else advanced).
    store.set(key, Bytes::from(valid)).await.expect("set");
    let repaired = tokio::time::timeout(
        Duration::from_secs(2),
        load_outstanding_receipt(&store, &id),
    )
    .await
    .expect("watchdog")
    .expect("repair load")
    .expect("present");
    assert_eq!(repaired, receipt);
}
