use crate::meta::repl::receipt::encode_within;
use crate::meta::repl::tests::hostile_input::mutations::envelope_with_generation;
use crate::meta::repl::{
    decode_receipt, encode_receipt, receipt_id, ReceiptBinding, ReceiptCounterDelta, ReceiptOp,
    ReceiptPhase, ReceiptTimestamp, ReceiptVersionMapping, ReplicationReceipt, MAX_RECEIPT_EVENTS,
    MAX_RECEIPT_OPS,
};

fn full_receipt() -> ReplicationReceipt {
    ReplicationReceipt {
        lineage_id: [3; 16],
        upstream_epoch: 7,
        predecessor_bookmark: 40,
        upstream_start: 41,
        upstream_end: 43,
        mapping: vec![
            ReceiptVersionMapping {
                upstream_version: 41,
                local_version: 101,
            },
            ReceiptVersionMapping {
                upstream_version: 43,
                local_version: 102,
            },
        ],
        ops: vec![
            ReceiptOp {
                table: "users".into(),
                key: vec![1, 2, 3],
                value: Some(vec![9, 8]),
            },
            ReceiptOp {
                table: "users".into(),
                key: vec![4, 5],
                value: None,
            },
        ],
        ops_per_event: vec![1, 1],
        bindings: vec![ReceiptBinding {
            interned_id: 12,
            name: "name".into(),
        }],
        downstream_events: vec![vec![1; 8], vec![2; 8]],
        timestamps: vec![
            ReceiptTimestamp {
                local_version: 101,
                ts_ms: 1_000,
            },
            ReceiptTimestamp {
                local_version: 102,
                ts_ms: 2_000,
            },
        ],
        counters: vec![ReceiptCounterDelta {
            table: "row_count".into(),
            before: 10,
            after: 11,
        }],
        phase: ReceiptPhase::Prepared,
    }
}

#[test]
fn receipt_round_trips_all_fields() {
    for phase in [
        ReceiptPhase::Prepared,
        ReceiptPhase::Materialized,
        ReceiptPhase::Checkpointed,
    ] {
        let receipt = ReplicationReceipt {
            phase,
            ..full_receipt()
        };
        let id = receipt_id(&receipt);
        let bytes = encode_receipt(&receipt).unwrap();
        assert_eq!(decode_receipt(&id, &bytes).unwrap(), receipt);
        assert_eq!(receipt.ops_per_event, vec![1, 1]);
    }
}

#[test]
fn receipt_id_is_deterministic_and_separating() {
    let receipt = full_receipt();
    assert_eq!(receipt_id(&receipt), receipt_id(&receipt));

    let mut mutated = receipt.clone();
    mutated.lineage_id = [4; 16];
    assert_ne!(receipt_id(&receipt), receipt_id(&mutated));

    let mut mutated = receipt.clone();
    mutated.upstream_epoch += 1;
    assert_ne!(receipt_id(&receipt), receipt_id(&mutated));

    let mut mutated = receipt.clone();
    mutated.mapping.push(ReceiptVersionMapping {
        upstream_version: 99,
        local_version: 999,
    });
    assert_ne!(receipt_id(&receipt), receipt_id(&mutated));

    let mut mutated = receipt.clone();
    mutated.ops.push(ReceiptOp {
        table: "extra".into(),
        key: vec![7],
        value: Some(vec![7]),
    });
    assert_ne!(receipt_id(&receipt), receipt_id(&mutated));

    let mut mutated = receipt.clone();
    mutated.phase = ReceiptPhase::Materialized;
    assert_ne!(receipt_id(&receipt), receipt_id(&mutated));
}

#[test]
fn decode_rejects_wrong_id() {
    let receipt = full_receipt();
    let bytes = encode_receipt(&receipt).unwrap();
    let mut other_id = receipt_id(&receipt);
    other_id[0] ^= 0xff;
    assert!(decode_receipt(&other_id, &bytes).is_err());
}

#[test]
fn decode_rejects_garbage_and_truncation() {
    let receipt = full_receipt();
    let bytes = encode_receipt(&receipt).unwrap();
    let id = receipt_id(&receipt);

    let mut garbage = vec![0u8; 64];
    for (i, byte) in garbage.iter_mut().enumerate() {
        *byte = (i * 37 % 251) as u8;
    }
    assert!(decode_receipt(&id, &garbage).is_err());
    assert!(decode_receipt(&id, &bytes[..bytes.len() / 2]).is_err());
    assert!(decode_receipt(&id, &[]).is_err());
}

#[test]
fn decode_rejects_trailing_bytes() {
    let receipt = full_receipt();
    let mut bytes = encode_receipt(&receipt).unwrap();
    bytes.push(0);
    assert!(decode_receipt(&receipt_id(&receipt), &bytes).is_err());
}

#[test]
fn decode_rejects_retired_generation() {
    // A record written before the Postcard migration carries no generation
    // byte at all, so the previous generation is refused rather than
    // re-interpreted.
    let receipt = full_receipt();
    let bytes = envelope_with_generation(1, &receipt);
    assert!(decode_receipt(&receipt_id(&receipt), &bytes).is_err());
}

#[test]
fn decode_rejects_unknown_generation() {
    let receipt = full_receipt();
    let bytes = envelope_with_generation(7, &receipt);
    assert!(decode_receipt(&receipt_id(&receipt), &bytes).is_err());
}

#[test]
fn decode_rejects_oversized_receipt() {
    let mut receipt = full_receipt();
    receipt.mapping = (0..=MAX_RECEIPT_EVENTS)
        .map(|i| ReceiptVersionMapping {
            upstream_version: i as u64,
            local_version: i as u64,
        })
        .collect();
    assert!(encode_receipt(&receipt).is_err());
}

/// One transaction may carry more operations than a batch may carry events.
#[test]
fn one_event_of_many_operations_round_trips() {
    let mut receipt = full_receipt();
    let op = receipt.ops[0].clone();
    receipt.ops = vec![op; MAX_RECEIPT_EVENTS + 904];
    receipt.ops_per_event = vec![receipt.ops.len() as u32 - 1, 1];
    let bytes = encode_receipt(&receipt).unwrap();
    assert!(decode_receipt(&receipt_id(&receipt), &bytes).unwrap() == receipt);
}

/// What the reader would refuse is never handed to the writer.
#[test]
fn a_record_above_its_cap_is_refused_before_it_is_stored() {
    let receipt = full_receipt();
    let len = encode_receipt(&receipt).unwrap().len();
    assert!(encode_within(&receipt, len).is_ok());
    let error = encode_within(&receipt, len - 1).unwrap_err().to_string();
    assert!(error.contains("budget"), "wrong refusal: {error}");
}

#[test]
fn receipt_with_mismatched_ops_per_event_rejected() {
    let mut receipt = full_receipt();
    receipt.ops_per_event = vec![2, 1];
    assert!(encode_receipt(&receipt).is_err());

    let mut receipt = full_receipt();
    receipt.ops_per_event = vec![1, 2];
    assert!(encode_receipt(&receipt).is_err());
}

#[test]
fn receipt_with_invalid_range_rejected() {
    let mut receipt = full_receipt();
    receipt.upstream_end = receipt.upstream_start - 1;
    assert!(encode_receipt(&receipt).is_err());
}

#[test]
fn size_bound_constants_are_sane() {
    const { assert!(MAX_RECEIPT_OPS >= MAX_RECEIPT_EVENTS) };
    const { assert!(MAX_RECEIPT_EVENTS >= 1) };
}
