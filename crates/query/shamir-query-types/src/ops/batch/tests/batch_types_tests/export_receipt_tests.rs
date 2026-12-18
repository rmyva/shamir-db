//! Receipt DTO + phase-name wire proofs for the online logical-export
//! admin ops (R3 step 2b). Split from `classification_tests.rs` for the
//! 1000-line layout limit.

use shamir_types::types::value::QueryValue;

#[test]
fn export_receipts_round_trip_typed_payloads() {
    let started = crate::admin::ExportStartReceipt {
        export_id: "exp-1".to_string(),
    };
    let encoded = rmp_serde::to_vec_named(&started).expect("encode start receipt");
    let decoded: crate::admin::ExportStartReceipt =
        rmp_serde::from_slice(&encoded).expect("decode start receipt");
    assert_eq!(decoded, started);

    let status = crate::admin::ExportStatusReceipt {
        export_id: "exp-1".to_string(),
        phase: crate::admin::ExportPhase::Done,
        sections: 12,
        items: 3456,
        bytes: 789_012,
        artifact_name: Some("export-exp-1.dump".to_string()),
        failure: None,
    };
    let encoded = rmp_serde::to_vec_named(&status).expect("encode status receipt");
    let decoded: crate::admin::ExportStatusReceipt =
        rmp_serde::from_slice(&encoded).expect("decode status receipt");
    assert_eq!(decoded, status);

    let failed = crate::admin::ExportStatusReceipt {
        export_id: "exp-2".to_string(),
        phase: crate::admin::ExportPhase::Failed,
        sections: 3,
        items: 10,
        bytes: 256,
        artifact_name: None,
        failure: Some(crate::admin::ExportFailure::TimedOut),
    };
    let encoded = rmp_serde::to_vec_named(&failed).expect("encode failed receipt");
    let decoded: crate::admin::ExportStatusReceipt =
        rmp_serde::from_slice(&encoded).expect("decode failed receipt");
    assert_eq!(decoded, failed);
    assert_eq!(decoded.failure, Some(crate::admin::ExportFailure::TimedOut));

    let cancel = crate::admin::ExportCancelReceipt { cancelled: true };
    let encoded = rmp_serde::to_vec_named(&cancel).expect("encode cancel receipt");
    let decoded: crate::admin::ExportCancelReceipt =
        rmp_serde::from_slice(&encoded).expect("decode cancel receipt");
    assert_eq!(decoded, cancel);
}

#[test]
fn export_phase_and_failure_names_are_snake_case() {
    // rmp-serde's default enum config (no explicit variant-encoding
    // override) emits a unit variant as a MessagePack *string*, i.e. the
    // variant name plus the msgpack str header byte — never bare UTF-8.
    // Decode through QueryValue (like `repl_nested_enums_wire_shape`
    // above) and assert the literal snake_case name instead of comparing
    // raw bytes.
    let phase_bytes =
        rmp_serde::to_vec_named(&crate::admin::ExportPhase::WaitingForGate).expect("encode phase");
    let phase: QueryValue = rmp_serde::from_slice(&phase_bytes).expect("decode phase");
    assert_eq!(phase.as_str(), Some("waiting_for_gate"));

    let phase_bytes =
        rmp_serde::to_vec_named(&crate::admin::ExportPhase::Done).expect("encode phase");
    let phase: QueryValue = rmp_serde::from_slice(&phase_bytes).expect("decode phase");
    assert_eq!(phase.as_str(), Some("done"));

    let failure_bytes = rmp_serde::to_vec_named(&crate::admin::ExportFailure::UnsupportedContent)
        .expect("encode failure");
    let failure: QueryValue = rmp_serde::from_slice(&failure_bytes).expect("decode failure");
    assert_eq!(failure.as_str(), Some("unsupported_content"));
}
