//! Hostile-input cases for `meta::repl::receipt` (`decode_receipt`):
//! producer-made seed controls, prefix/replacement/random mutations, budget
//! behavior, post-refusal state.
//!
//! A stored receipt is `[envelope][generation: u8][Postcard payload]` (see
//! `crate::record_blob`), and that framing is what the cases below attack:
//!
//! * every producer here is the real encoder (`encode_payload` /
//!   `encode_receipt`), never hand-written hex;
//! * `MAX_RECEIPT_BYTES` is now enforced BEFORE any decoding, which
//!   the over-budget case pins together with its allocation bound — the bound
//!   the old bincode format documented but did not enforce;
//! * the bincode-era record is a typed refusal, never a re-interpretation:
//!   it has no generation byte and its typed payload is not Postcard;
//! * the declared-count pre-scan of the bincode format is gone with the
//!   format. Decoding is bounded by the input cap and, after the
//!   decode, by `validate`'s structural bounds, which the over-policy cases
//!   still drive.

use crate::meta::repl::bookmark_v3::receipt_pointer_resolves;
use crate::meta::repl::receipt::{load_outstanding_receipt, receipt_key, MAX_RECEIPT_BYTES};
use crate::meta::repl::tests::hostile_input::mutations::{
    byte_replacements, envelope_of, envelope_with_generation, first_diff_offset, proper_prefixes,
    random_strings, retired_envelope_record, rewrite_le,
};
use crate::meta::repl::tests::hostile_input::prng::SEED_RECEIPT;
use crate::meta::repl::tests::hostile_input::watchdog::{
    allocated_bytes, case_fail, large_allocation_count, run_case, run_case_within,
};
use crate::meta::repl::{
    decode_receipt, encode_receipt, receipt_id, ReceiptOp, ReceiptPhase, ReceiptVersionMapping,
    ReplicationReceipt, MAX_RECEIPT_EVENTS, MAX_RECEIPT_OPS,
};
use crate::record_blob;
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
fn retired_generation_is_refused() {
    let receipt = seed_receipt();
    let id = receipt_id(&receipt);
    let current = envelope_of(&receipt);
    // Locate the generation byte by diffing two real encoder outputs that
    // differ only in it: a one-byte field in every envelope framing.
    let probe = envelope_with_generation(record_blob::GENERATION.wrapping_add(1), &receipt);
    let offset = first_diff_offset(&current, &probe).expect("generation byte not located");
    for (label, generation) in [
        ("previous", record_blob::GENERATION - 1),
        ("unknown", record_blob::GENERATION.wrapping_add(1)),
        ("max", u8::MAX),
    ] {
        let name = format!("receipt:generation:{label}");
        let mutated = rewrite_le(&current, offset, 1, u64::from(generation));
        assert_ne!(current, mutated, "generation mutation did not change bytes");
        let case_input = mutated.clone();
        run_case(&name, &case_input, {
            let name = name.clone();
            let input = mutated.clone();
            move || match decode_receipt(&id, &input) {
                Ok(_) => case_fail(
                    &name,
                    offset,
                    generation,
                    &input,
                    "retired generation decoded",
                ),
                Err(DbError::Storage(message)) => {
                    assert!(
                        message.contains("record generation"),
                        "expected a generation refusal, got: {message}"
                    );
                }
                Err(other) => refused(&name, offset, generation, &input, &other),
            }
        });
    }
}

/// The pre-migration record: the retired envelope magic over a typed payload,
/// with no generation byte. Built through [`retired_envelope_record`] because
/// the encoder that wrote such files is gone; the refusal dispatches on the
/// magic, which is the fact every real old file carries.
#[test]
fn retired_envelope_record_is_refused() {
    // The receipt is recovered from its own id, so any id resolves the case.
    let id = receipt_id(&seed_receipt());
    // Leading `u16` of the retired receipt record: its tuple version word.
    let legacy = retired_envelope_record(&[0x02, 0x00]);
    let case_input = legacy.clone();
    run_case(
        "receipt:retired-envelope",
        &case_input,
        move || match decode_receipt(&id, &legacy) {
            Ok(_) => case_fail(
                "receipt:retired-envelope",
                0,
                legacy.first().copied().unwrap_or(0),
                &legacy,
                "pre-migration record decoded",
            ),
            Err(DbError::Storage(_)) => {}
            Err(other) => refused(
                "receipt:retired-envelope",
                0,
                legacy.first().copied().unwrap_or(0),
                &legacy,
                &other,
            ),
        },
    );
}

#[test]
fn content_counts_above_policy_are_refused() {
    // Structural: MAX_RECEIPT_EVENTS + 1 mapping entries (receipt.rs's
    // `validate`). The producer encodes it — the payload encoder does not
    // validate — so the refusal must come from the decoder.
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
        move || match decode_receipt(&id, &bytes) {
            Ok(_) => case_fail("receipt:counts:events-over-policy", 0, 0, &bytes, "decoded"),
            Err(DbError::Storage(message)) => {
                assert!(
                    message.contains("structural size bounds"),
                    "wrong refusal: {message}"
                );
            }
            Err(other) => refused("receipt:counts:events-over-policy", 0, 0, &bytes, &other),
        },
    );

    // Per-op cap: MAX_RECEIPT_OPS + 1 ops with the other vectors empty.
    let mut receipt = seed_receipt();
    receipt.mapping = vec![ReceiptVersionMapping {
        upstream_version: 1,
        local_version: 1,
    }];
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
    run_case_within(
        "receipt:counts:ops-over-policy",
        &case_input,
        OVER_BUDGET_BUDGET,
        move || match decode_receipt(&id, &bytes) {
            Ok(_) => case_fail("receipt:counts:ops-over-policy", 0, 0, &bytes, "decoded"),
            Err(DbError::Storage(message)) => {
                assert!(
                    message.contains("structural size bounds"),
                    "wrong refusal: {message}"
                );
            }
            Err(other) => refused("receipt:counts:ops-over-policy", 0, 0, &bytes, &other),
        },
    );
}

/// Budget of the over-cap cases: a million operations, or a record as large as
/// the byte cap.
const OVER_BUDGET_BUDGET: Duration = Duration::from_secs(30);

#[test]
fn over_budget_record_is_refused_before_decode() {
    let receipt = seed_receipt();
    let id = receipt_id(&receipt);
    // A real record padded past the cap: only its length may be looked at.
    let mut encoded = envelope_of(&receipt);
    encoded.resize(MAX_RECEIPT_BYTES + 1, 0);
    assert!(
        encoded.len() > MAX_RECEIPT_BYTES,
        "body not over the byte cap: {} <= {MAX_RECEIPT_BYTES}",
        encoded.len()
    );
    let head: Vec<u8> = encoded[..128].to_vec();
    run_case_within(
        "receipt:over-budget",
        &head,
        OVER_BUDGET_BUDGET,
        move || {
            let spent = allocated_bytes();
            let large = large_allocation_count();
            match decode_receipt(&id, &encoded) {
                Ok(_) => case_fail(
                    "receipt:over-budget",
                    0,
                    0,
                    &encoded[..128],
                    "over-budget record decoded",
                ),
                Err(DbError::Storage(message)) => {
                    assert!(message.contains("budget"), "wrong refusal: {message}");
                }
                Err(other) => refused("receipt:over-budget", 0, 0, &encoded[..128], &other),
            }
            // The cap is a PRE-decode check: no element buffer and no payload may
            // be reserved for a record that is already over budget.
            assert_eq!(
                large_allocation_count() - large,
                0,
                "over-budget refusal allocated a large buffer"
            );
            assert!(
                allocated_bytes() - spent < 64 * 1024,
                "over-budget refusal allocated {} bytes",
                allocated_bytes() - spent
            );
        },
    );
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
        Duration::from_secs(30),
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
        Duration::from_secs(30),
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
        Duration::from_secs(30),
        receipt_pointer_resolves(&store, &bookmark),
    )
    .await
    .expect("watchdog")
    .expect("pointer check");
    assert!(!resolves, "corrupt receipt resolved");

    // Repairing restores the accepted state (nothing else advanced).
    store.set(key, Bytes::from(valid)).await.expect("set");
    let repaired = tokio::time::timeout(
        Duration::from_secs(30),
        load_outstanding_receipt(&store, &id),
    )
    .await
    .expect("watchdog")
    .expect("repair load")
    .expect("present");
    assert_eq!(repaired, receipt);
}
