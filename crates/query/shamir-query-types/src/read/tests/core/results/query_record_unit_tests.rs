//! Unit tests for `QueryRecord` (moved out of `read/core/query_record.rs`).

use std::str::FromStr;

use serde_bytes::ByteBuf;
use shamir_types::mpack;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::admin::types::changes_since_response::{
    ChangeOpKind, ChangesSinceEvent, ChangesSinceRecordChange, ChangesSinceResponse,
};
use crate::admin::types::migration_ops::{
    ExportCancelReceipt, ExportFailure, ExportPhase, ExportStartReceipt, ExportStatusReceipt,
};
use crate::admin::types::schema_migration::{
    SchemaMigrationApplyResult, SchemaMigrationChecksumValidation, SchemaMigrationMetadata,
    SchemaMigrationPlanResult, SchemaMigrationPredecessor, SchemaMigrationStatusResult,
    SchemaMigrationTarget, SchemaMigrationWarning,
};
use crate::read::{QueryRecord, ReplyTypeId, TypedReplyDto};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::write::InsertedRecord;

/// `Direct` and a freshly-deserialized copy of the same msgpack payload
/// must produce byte-identical re-serialization.
#[test]
fn direct_round_trips_via_msgpack() {
    let mut map = new_map_wc(3);
    map.insert("name".to_string(), QueryValue::Str("alice".to_string()));
    map.insert("age".to_string(), QueryValue::Int(30));
    map.insert("active".to_string(), QueryValue::Bool(true));
    let direct = QueryRecord::Direct(QueryValue::Map(map));

    let bytes = rmp_serde::to_vec_named(&direct).unwrap();
    let back: QueryRecord = rmp_serde::from_slice(&bytes).unwrap();

    // Must be Direct after round-trip (not any legacy variant).
    assert!(
        matches!(&back, QueryRecord::Direct(_)),
        "round-trip must yield Direct, got {back:?}"
    );

    // Re-serialize and compare bytes.
    let bytes2 = rmp_serde::to_vec_named(&back).unwrap();
    assert_eq!(bytes, bytes2, "re-serialized bytes must be identical");
}

/// C1: `QueryRecord::Inserted(rec)` must serialise to non-empty msgpack
/// bytes, and its `as_value()` must expose the fields correctly.
#[test]
fn inserted_variant_serializes_and_exposes_fields() {
    let mut map = new_map_wc(3);
    map.insert("name".to_string(), QueryValue::Str("widget".to_string()));
    map.insert("qty".to_string(), QueryValue::Int(42));
    map.insert("score".to_string(), QueryValue::F64(3.5));
    let id = RecordId::system("test-id-00");
    let rec = InsertedRecord {
        id: Some(id),
        fields: QueryValue::Map(map.clone()),
    };

    // Inserted path (server-side, never reaches a deserializer in this test).
    let inserted = QueryRecord::Inserted(rec.clone());

    let ins_mp = rmp_serde::to_vec_named(&inserted).unwrap();

    // Must round-trip as QueryValue via as_value().
    let v = inserted.as_value();
    assert_eq!(v.get("qty").and_then(QueryValue::as_i64), Some(42));
    assert_eq!(v.get("name").and_then(QueryValue::as_str), Some("widget"));

    // Sanity: non-empty wire bytes produced.
    assert!(!ins_mp.is_empty());
}

// ── IdBytes round-trip (msgpack wire codec) ───────────────────────────────

/// `QueryRecord::IdBytes` must survive a msgpack serialize → deserialize
/// cycle unchanged. Serialization must emit msgpack `bin` (0xc4/0xc5/0xc6),
/// and deserialization of the `bin` token must reconstruct `IdBytes`.
#[test]
fn id_bytes_roundtrip_via_msgpack() {
    // A tiny fake id-keyed msgpack map payload.
    let payload: Vec<u8> = vec![0x82, 0x01, 0xa5, 0x61, 0x6c, 0x69, 0x63, 0x65];
    let record = QueryRecord::IdBytes(ByteBuf::from(payload.clone()));

    // Serialize to msgpack.
    let bytes = rmp_serde::to_vec_named(&record).unwrap();

    // Must contain a bin marker (0xc4 = bin8, 0xc5 = bin16, 0xc6 = bin32).
    let has_bin_marker = bytes.contains(&0xc4) || bytes.contains(&0xc5) || bytes.contains(&0xc6);
    assert!(
        has_bin_marker,
        "IdBytes must serialize as msgpack bin, not as an array: bytes={bytes:x?}"
    );

    // Full round-trip: deserialize must produce IdBytes with identical bytes.
    let back: QueryRecord = rmp_serde::from_slice(&bytes).unwrap();
    match back {
        QueryRecord::IdBytes(b) => {
            assert_eq!(
                b.as_ref(),
                payload.as_slice(),
                "deserialized bytes must match"
            );
        }
        other => panic!("expected IdBytes, got {other:?}"),
    }
}

/// A msgpack map payload must deserialize to `Direct(QueryValue::Map)`.
#[test]
fn map_payload_deserializes_as_direct() {
    let mut map = new_map_wc(2);
    map.insert("name".to_string(), QueryValue::Str("alice".to_string()));
    map.insert("age".to_string(), QueryValue::Int(30));
    let original = QueryRecord::Direct(QueryValue::Map(map));

    // Serialize via the existing path (produces a msgpack map, not bin).
    let bytes = rmp_serde::to_vec_named(&original).unwrap();

    // Deserializer must route a map token to Direct.
    let back: QueryRecord = rmp_serde::from_slice(&bytes).unwrap();
    match &back {
        QueryRecord::Direct(qv) => {
            assert_eq!(qv.get("name").and_then(QueryValue::as_str), Some("alice"));
            assert_eq!(qv.get("age").and_then(QueryValue::as_i64), Some(30));
        }
        other => panic!("expected Direct variant for a map payload, got {other:?}"),
    }
}

/// PartialEq normalises via QueryValue — Direct and Inserted holding the
/// same data must compare equal.
#[test]
fn partial_eq_direct_vs_inserted() {
    let fields = mpack!({ "x": 1, "y": "z" });
    let d = QueryRecord::Direct(fields.clone());
    // Build an Inserted with no id so as_value() = fields.
    let ins = QueryRecord::Inserted(InsertedRecord { id: None, fields });
    // Both produce the same as_value(); they must be equal.
    assert_eq!(d, ins);
}

#[test]
fn reply_type_ids_pin_export_and_reserved_slots() {
    let ids = [
        ReplyTypeId::ExportStartReceipt,
        ReplyTypeId::ExportStatusReceipt,
        ReplyTypeId::ExportCancelReceipt,
        ReplyTypeId::SeedRepositoryStatusReserved,
        ReplyTypeId::ChangesSinceResponseDeferred,
        ReplyTypeId::SchemaMigrationApplyResultDeferred,
        ReplyTypeId::SchemaMigrationPlanResultDeferred,
        ReplyTypeId::SchemaMigrationStatusResultDeferred,
        ReplyTypeId::SeedRepositoryStatusLive,
    ];
    assert_eq!(ids.map(ReplyTypeId::id), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn typed_export_records_keep_legacy_named_projection_bytes() {
    let records = [
        QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStartReceipt(
            ExportStartReceipt {
                export_id: "e".to_string(),
            },
        ))),
        QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStatusReceipt(
            ExportStatusReceipt {
                export_id: "e".to_string(),
                phase: ExportPhase::Done,
                sections: 1,
                items: 2,
                bytes: 3,
                artifact_name: Some("n".to_string()),
                failure: Some(ExportFailure::Io),
            },
        ))),
        QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportCancelReceipt(
            ExportCancelReceipt { cancelled: true },
        ))),
    ];
    let projections = [
        mpack!({ "export_id": "e" }),
        mpack!({
            "export_id": "e",
            "phase": "done",
            "sections": 1,
            "items": 2,
            "bytes": 3,
            "artifact_name": "n",
            "failure": "io"
        }),
        mpack!({ "cancelled": true }),
    ];
    for (record, projection) in records.iter().zip(projections.iter()) {
        assert_eq!(
            rmp_serde::to_vec_named(record).unwrap(),
            rmp_serde::to_vec_named(projection).unwrap()
        );
    }
}

#[test]
fn typed_export_records_use_numeric_golden_envelopes_and_roundtrip() {
    let records = [
        (
            QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStartReceipt(
                ExportStartReceipt {
                    export_id: "e".to_string(),
                },
            ))),
            vec![0x81, 0x00, 0x81, 0x00, 0xa1, b'e'],
        ),
        (
            QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportStatusReceipt(
                ExportStatusReceipt {
                    export_id: "e".to_string(),
                    phase: ExportPhase::Done,
                    sections: 1,
                    items: 2,
                    bytes: 3,
                    artifact_name: Some("n".to_string()),
                    failure: Some(ExportFailure::Io),
                },
            ))),
            vec![
                0x81, 0x01, 0x87, 0x00, 0xa1, b'e', 0x01, 0x03, 0x02, 0x01, 0x03, 0x02, 0x04, 0x03,
                0x05, 0xa1, b'n', 0x06, 0x02,
            ],
        ),
        (
            QueryRecord::TypedReply(Box::new(TypedReplyDto::ExportCancelReceipt(
                ExportCancelReceipt { cancelled: true },
            ))),
            vec![0x81, 0x02, 0x81, 0x00, 0xc3],
        ),
        (
            QueryRecord::TypedReply(Box::new(TypedReplyDto::ChangesSinceResponse(
                ChangesSinceResponse {
                    changes_since: 7,
                    events: Vec::new(),
                    gap_at: None,
                    visible_through: Some(8),
                },
            ))),
            vec![
                0x81, 0x04, 0x84, 0x00, 0x07, 0x01, 0x90, 0x02, 0xc0, 0x03, 0x08,
            ],
        ),
    ];
    for (record, expected) in records {
        let encoded = wire_encode(&record).unwrap();
        assert_eq!(encoded, expected);
        assert_eq!(wire_decode::<QueryRecord>(&encoded).unwrap(), record);
    }
}

#[test]
fn typed_changes_since_reply_roundtrips_u64_max_and_binary_changes() {
    let value = ChangesSinceResponse {
        changes_since: u64::MAX,
        events: vec![ChangesSinceEvent {
            repo: "repo".to_string(),
            commit_version: u64::MAX,
            tx_id: u64::MAX - 1,
            actor: shamir_types::access::Actor::Admin(u64::MAX),
            timestamp_ns: u64::MAX - 2,
            changes: vec![
                ChangesSinceRecordChange {
                    table: "items".to_string(),
                    key: vec![0, 1, 2, 255],
                    op: ChangeOpKind::Put,
                    value: Some(vec![9, 0, 8, 255]),
                },
                ChangesSinceRecordChange {
                    table: "items".to_string(),
                    key: vec![4, 5],
                    op: ChangeOpKind::Delete,
                    value: None,
                },
            ],
        }],
        gap_at: Some(u64::MAX - 3),
        visible_through: Some(u64::MAX - 4),
    };
    let record = QueryRecord::TypedReply(Box::new(TypedReplyDto::ChangesSinceResponse(value)));
    let bytes = wire_encode(&record).unwrap();
    assert_eq!(&bytes[..2], &[0x81, 0x04]);
    assert_eq!(wire_decode::<QueryRecord>(&bytes).unwrap(), record);
}

#[test]
fn typed_migration_replies_use_numeric_golden_envelopes_and_roundtrip() {
    let apply = SchemaMigrationApplyResult {
        protocol_version: 1,
        migration_id: "m".to_string(),
        ordinal: 3,
        checksum: [0; 32],
        status: "applied".to_string(),
        applied_at_unix_micros: Some(5),
        fence_generation: Some(9),
        error: None,
    };
    let status = SchemaMigrationStatusResult {
        protocol_version: 1,
        target: SchemaMigrationTarget {
            database_identity: RecordId::from_str("1111111111111111").unwrap(),
        },
        last_applied_id: None,
        last_applied_ordinal: 0,
        last_applied_checksum: None,
        checksum_validation: SchemaMigrationChecksumValidation::NotChecked,
        in_flight: None,
        error: None,
        fence_generation: 0,
        applied: Vec::new(),
    };
    let plan = SchemaMigrationPlanResult {
        protocol_version: 1,
        migration: SchemaMigrationMetadata {
            id: String::new(),
            ordinal: 0,
            display_name: String::new(),
            canonical_version: 1,
        },
        checksum: [0; 32],
        predecessor: SchemaMigrationPredecessor {
            migration_id: None,
            ordinal: 0,
            checksum: [0; 32],
        },
        operations: Vec::new(),
        total_work_bound: None,
        warnings: vec![SchemaMigrationWarning::MaintenanceFenceRequired],
        recovery_summary: None,
        requires_server_wide_fence: None,
    };
    let records = [
        (
            QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaMigrationApplyResult(
                apply.clone(),
            ))),
            vec![
                0x81, 0x05, 0x87, 0x00, 0x01, 0x01, 0xa1, 0x6d, 0x02, 0x03, 0x03, 0xdc, 0x00, 0x20,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x04, 0xa7, 0x61, 0x70, 0x70, 0x6c, 0x69, 0x65, 0x64, 0x05,
                0x05, 0x06, 0x09,
            ],
        ),
        (
            QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaMigrationStatusResult(
                status.clone(),
            ))),
            vec![
                0x81, 0x07, 0x85, 0x00, 0x01, 0x01, 0x81, 0x00, 0xb0, 0x31, 0x31, 0x31, 0x31, 0x31,
                0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x03, 0x00, 0x05,
                0x04, 0x08, 0x00,
            ],
        ),
        (
            QueryRecord::TypedReply(Box::new(TypedReplyDto::SchemaMigrationPlanResult(
                plan.clone(),
            ))),
            vec![
                0x81, 0x06, 0x86, 0x00, 0x01, 0x01, 0x84, 0x00, 0xa0, 0x01, 0x00, 0x02, 0xa0, 0x03,
                0x01, 0x02, 0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x82, 0x01, 0x00, 0x02,
                0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x90, 0x06, 0x91, 0x01,
            ],
        ),
    ];
    for (record, expected) in records {
        let encoded = wire_encode(&record).unwrap();
        assert_eq!(encoded, expected);
        assert_eq!(wire_decode::<QueryRecord>(&encoded).unwrap(), record);
    }
}

#[test]
fn numeric_row_maps_travel_beside_typed_records() {
    let mut payloads = Vec::new();
    for value in [
        TypedReplyDto::ExportStartReceipt(ExportStartReceipt {
            export_id: "e".to_string(),
        }),
        TypedReplyDto::ExportStatusReceipt(ExportStatusReceipt {
            export_id: "e".to_string(),
            phase: ExportPhase::Done,
            sections: 1,
            items: 2,
            bytes: 3,
            artifact_name: None,
            failure: None,
        }),
        TypedReplyDto::ExportCancelReceipt(ExportCancelReceipt { cancelled: true }),
    ] {
        // Generic data rows travel as numeric tag-22 Full rows keyed by
        // K(F) binary field keys; Direct maps are local-only.
        let mut row = shamir_collections::TMap::default();
        row.insert(
            crate::read::FieldId::new(1).unwrap(),
            crate::ops::write::DVal::String("data".to_string()),
        );
        payloads.push(QueryRecord::TypedReply(Box::new(value)));
        payloads.push(QueryRecord::Full(crate::ops::write::DVal::Map(row), None));
    }
    let response = crate::batch::BatchResponse {
        id: 0,
        results: {
            let mut results = shamir_collections::TMap::default();
            results.insert(
                crate::read::OpSlot(0),
                crate::read::QueryResult::records_only(vec![
                    payloads[0].clone(),
                    payloads[1].clone(),
                ]),
            );
            results.insert(
                crate::read::OpSlot(1),
                crate::read::QueryResult::records_only(vec![
                    payloads[2].clone(),
                    payloads[3].clone(),
                ]),
            );
            results.insert(
                crate::read::OpSlot(2),
                crate::read::QueryResult::records_only(vec![
                    payloads[4].clone(),
                    payloads[5].clone(),
                ]),
            );
            results
        },
        execution_plan: vec![vec![
            crate::read::OpSlot(0),
            crate::read::OpSlot(1),
            crate::read::OpSlot(2),
        ]],
        edge_provenance: shamir_collections::TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: shamir_collections::TMap::default(),
    };
    let bytes = wire_encode(&response).unwrap();
    let decoded: crate::batch::BatchResponse = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, response);
    for slot in [
        crate::read::OpSlot(0),
        crate::read::OpSlot(1),
        crate::read::OpSlot(2),
    ] {
        assert!(matches!(
            &decoded.results[&slot].records[0],
            QueryRecord::TypedReply(_)
        ));
        assert!(matches!(
            &decoded.results[&slot].records[1],
            QueryRecord::Full(crate::ops::write::DVal::Map(_), _)
        ));
    }
}

#[test]
fn typed_reply_decode_refuses_unknown_reserved_and_malformed_envelopes() {
    assert!(matches!(
        wire_decode::<QueryRecord>(&[0x81, 0x09, 0xc0]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    // ID 3 stays reserved: neither emitted nor accepted.
    assert!(matches!(
        wire_decode::<QueryRecord>(&[0x81, 3, 0xc0]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    // The migration family (ids 5-7) decodes its typed payload; a nil
    // payload fails as a decode error, not as an unknown identifier.
    for id in [5, 6, 7] {
        assert!(matches!(
            wire_decode::<QueryRecord>(&[0x81, id, 0xc0]),
            Err(StrictIdsError::Decode(_))
        ));
    }
    assert!(matches!(
        wire_decode::<TypedReplyDto>(&[0x80]),
        Err(StrictIdsError::InvalidShape)
    ));
    assert!(matches!(
        wire_decode::<TypedReplyDto>(&[0x81, 0xa1, b'0', 0xc0]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<QueryRecord>(&[0x81, 0x00, 0xa1, b'x']),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<QueryRecord>(&[0x82, 0x00, 0x81, 0x00, 0xa1, b'e', 0x01, 0xc0]),
        Err(StrictIdsError::MultipleEntries)
    ));
    assert!(matches!(
        wire_decode::<TypedReplyDto>(&[0x82, 0x00, 0x81, 0x00, 0xa1, b'e', 0x01, 0xc0]),
        Err(StrictIdsError::MultipleEntries)
    ));
    assert!(matches!(
        wire_decode::<QueryRecord>(&[0x81, 0xd0, 0x00, 0xc0]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(
        wire_decode::<QueryRecord>(&[0x81, 0x04, 0xc0]),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(matches!(
        wire_decode::<QueryRecord>(&[0x81, 0x04, 0x80]),
        Err(StrictIdsError::Decode(_))
    ));
}

#[test]
fn export_enum_numeric_variant_id_is_pinned() {
    assert_eq!(wire_encode(&ExportPhase::Done).unwrap(), vec![0x03]);
    assert_eq!(wire_encode(&ExportFailure::Io).unwrap(), vec![0x02]);
}
