use serde::Serialize;
use shamir_types::types::record_id::RecordId;

use crate::admin::types::function_ops::DropFunctionOp;
use crate::admin::types::schema_migration::protocol::{
    SchemaMigrationAdminOp, SchemaMigrationApplyRequest, SchemaMigrationPlanRequest,
    SchemaMigrationPredecessor, SchemaMigrationStatusRequest, SchemaMigrationSubmission,
    SchemaMigrationTarget,
};
use crate::admin::types::schema_migration::SchemaMigrationMetadata;
use crate::admin::types::schema_migration::SchemaMigrationOp;
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn target_zero() -> SchemaMigrationTarget {
    SchemaMigrationTarget {
        database_identity: RecordId([0; 16]),
    }
}

fn predecessor_zero() -> SchemaMigrationPredecessor {
    SchemaMigrationPredecessor {
        migration_id: None,
        ordinal: 0,
        checksum: [0; 32],
    }
}

fn status_request() -> SchemaMigrationStatusRequest {
    SchemaMigrationStatusRequest {
        protocol_version: 1,
        target: target_zero(),
    }
}

fn plan_request() -> SchemaMigrationPlanRequest {
    SchemaMigrationPlanRequest {
        protocol_version: 1,
        target: target_zero(),
        expected_predecessor: predecessor_zero(),
        migrations: vec![],
    }
}

fn apply_request() -> SchemaMigrationApplyRequest {
    SchemaMigrationApplyRequest {
        protocol_version: 1,
        target: target_zero(),
        expected_predecessor: predecessor_zero(),
        expected_fence_generation: 0,
        migration: SchemaMigrationSubmission {
            metadata: SchemaMigrationMetadata {
                id: String::new(),
                ordinal: 0,
                display_name: String::new(),
                canonical_version: 1,
            },
            function_dependencies: vec![],
            operations: vec![SchemaMigrationOp::DropFunction(Box::new(DropFunctionOp {
                drop_function: "f".to_owned(),
                if_exists: false,
                hmac: None,
            }))],
            checksum: [0; 32],
        },
    }
}

fn assert_variant_payload(value: &SchemaMigrationAdminOp, index: u8, payload: &impl Serialize) {
    let bytes = wire_encode(value).unwrap();
    assert_eq!(&bytes[..2], &[0x81, index]);
    assert_eq!(&bytes[2..], wire_encode(payload).unwrap());
}

#[test]
fn schema_migration_admin_op_variant_indexes() {
    let status = SchemaMigrationAdminOp::ApplicationSchemaStatus(status_request());
    let plan = SchemaMigrationAdminOp::ApplicationSchemaPlan(plan_request());
    let apply = SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(apply_request());
    // All three variants are checked in declaration order: status=0, plan=1, apply=2.
    assert_variant_payload(&status, 0, &status_request());
    assert_variant_payload(&plan, 1, &plan_request());
    // Apply traverses the nested Submission and its DropFunction operation; its complete numeric
    // bytes are hand-derived below.
    assert_variant_payload(&apply, 2, &apply_request());
    for value in [&status, &plan, &apply] {
        let bytes = wire_encode(value).unwrap();
        assert_eq!(
            wire_decode::<SchemaMigrationAdminOp>(&bytes).unwrap(),
            (*value).clone()
        );
    }
}

#[test]
fn schema_migration_admin_op_has_manual_numeric_oracles() {
    // The status oracle uses only u16, the custom RecordId string, and nested indexed maps.
    let status = SchemaMigrationAdminOp::ApplicationSchemaStatus(status_request());
    const STATUS_NUMERIC: &[u8] = &[
        0x81, 0x00, 0x82, 0x00, 0x01, 0x01, 0x81, 0x00, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1',
        b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1',
    ];
    assert_eq!(wire_encode(&status).unwrap(), STATUS_NUMERIC);
    assert_eq!(
        wire_decode::<SchemaMigrationAdminOp>(STATUS_NUMERIC).unwrap(),
        status
    );

    // Plan uses empty migrations to avoid crossing the unconverted Vec<SchemaMigrationSubmission>
    // boundary (Submission nests Metadata and Vec<SchemaMigrationOp>), and otherwise only scalar,
    // string, or fixed-u8-array values. The predecessor's absent migration_id retains index 0,
    // so ordinal/checksum remain field ids 1 and 2.
    let plan = SchemaMigrationAdminOp::ApplicationSchemaPlan(plan_request());
    const PLAN_NUMERIC: &[u8] = &[
        0x81, 0x01, 0x84, 0x00, 0x01, 0x01, 0x81, 0x00, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1',
        b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', 0x02, 0x82, 0x01, 0x00, 0x02,
        0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x90,
    ];
    assert_eq!(wire_encode(&plan).unwrap(), PLAN_NUMERIC);
    assert_eq!(
        wire_decode::<SchemaMigrationAdminOp>(PLAN_NUMERIC).unwrap(),
        plan
    );
    // Apply crosses the populated Submission boundary: function_dependencies is skipped but keeps
    // field id 1, operations is id 2, and both submission/request checksums retain array form.
    let apply = SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(apply_request());
    const APPLY_NUMERIC: &[u8] = &[
        0x81, 0x02, 0x85, 0x00, 0x01, 0x01, 0x81, 0x00, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1',
        b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', 0x02, 0x82, 0x01, 0x00, 0x02,
        0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x04, 0x83, 0x00, 0x84, 0x00, 0xa0, 0x01, 0x00,
        0x02, 0xa0, 0x03, 0x01, 0x02, 0x91, 0x81, 0x0a, 0x81, 0x00, 0xa1, b'f', 0x03, 0xdc, 0x00,
        0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00,
    ];
    assert_eq!(wire_encode(&apply).unwrap(), APPLY_NUMERIC);
    assert_eq!(
        wire_decode::<SchemaMigrationAdminOp>(APPLY_NUMERIC).unwrap(),
        apply
    );
}

#[test]
fn schema_migration_admin_op_has_manual_typed_error_cases() {
    // The shared helper assumes unit variant id 0 and payload variant id 1; this enum has three
    // newtype payload variants, so these equivalent typed-error cases are explicit here.
    const STATUS_PAYLOAD: &[u8] = &[
        0x82, 0x00, 0x01, 0x01, 0x81, 0x00, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1',
        b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1',
    ];
    let mut two_entries = vec![0x82, 0x00];
    two_entries.extend_from_slice(STATUS_PAYLOAD);
    two_entries.extend_from_slice(&[0x01, 0xc0]);
    let mut trailing = vec![0x81, 0x00];
    trailing.extend_from_slice(STATUS_PAYLOAD);
    trailing.push(0xff);
    let cases: &[(&[u8], typed_error_contract::Expected)] = &[
        (
            &[0x81, 0x63, 0xc0],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            &[0xd0, 0x00],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            &[0x81, 0xd0, 0x00, 0x80],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            &[0x81, 0xa1, b'x', 0x80],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (&[0x80], typed_error_contract::Expected::InvalidShape),
        (&[0xc0], typed_error_contract::Expected::InvalidShape),
        (&[0xa1, b'x'], typed_error_contract::Expected::InvalidShape),
        (&[0x90], typed_error_contract::Expected::InvalidShape),
        (
            &two_entries,
            typed_error_contract::Expected::MultipleEntries,
        ),
        (&[0x81, 0x00, 0xc0], typed_error_contract::Expected::Decode),
        (&trailing, typed_error_contract::Expected::Decode),
    ];
    for &(bytes, expected) in cases {
        let error = wire_decode::<SchemaMigrationAdminOp>(bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
    }
}

#[test]
fn schema_migration_admin_op_rejects_unknown_and_positional_payloads() {
    // StatusRequest denies unknown fields; this extra request field must fail as Decode.
    let extra_request_field = [
        0x81, 0x00, 0x83, 0x00, 0x01, 0x01, 0x81, 0x00, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1',
        b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', 0x02, 0xc0,
    ];
    assert!(matches!(
        wire_decode::<SchemaMigrationAdminOp>(&extra_request_field),
        Err(StrictIdsError::Decode(_))
    ));

    // SchemaMigrationTarget also denies unknown fields inside the status payload.
    let extra_target_field = [
        0x81, 0x00, 0x82, 0x00, 0x01, 0x01, 0x82, 0x00, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1',
        b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', 0x01, 0xc0,
    ];
    assert!(matches!(
        wire_decode::<SchemaMigrationAdminOp>(&extra_target_field),
        Err(StrictIdsError::Decode(_))
    ));

    // The outer enum has no struct variants; its newtype variants contain struct DTO payloads,
    // whose positional arrays are therefore rejected specifically as PositionalStruct.
    let positional_status_payload = [0x81, 0x00, 0x92, 0x01, 0x80];
    assert!(matches!(
        wire_decode::<SchemaMigrationAdminOp>(&positional_status_payload),
        Err(StrictIdsError::PositionalStruct)
    ));
}

// PLAN_POPULATED_NUMERIC.len() = 122. Recount (1): root 81 01 (2) +
// payload map 84 (1) + pairs: 00 01 (2) | 01 target 81 00 b0+16 (20) |
// 02 predecessor 82 01 00 02 dc 00 20 +32 (40) | 03 91 submission (57) =
// 2+1+2+20+40+57 = 122. Recount (2): 2+1+ (2+20+40+57) = 122 bytes for
// const PLAN_POPULATED_NUMERIC (byte comparison below).
/// PLAN_POPULATED_NUMERIC_LEN: the 122-byte numeric plan frame length.
const PLAN_POPULATED_NUMERIC_LEN: usize = 122;
const PLAN_POPULATED_NUMERIC: &[u8] = &[
    0x81, 0x01, 0x84, 0x00, 0x01, 0x01, 0x81, 0x00, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1', b'1',
    b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', 0x02, 0x82, 0x01, 0x00, 0x02, 0xdc, 0x00,
    0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x03, 0x91, 0x83, 0x00, 0x84, 0x00, 0xa0, 0x01, 0x00, 0x02, 0xa0, 0x03, 0x01, 0x02, 0x91,
    0x81, 0x0a, 0x81, 0x00, 0xa1, b'f', 0x03, 0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
]; // 122 bytes (root 2 + protocol pair 2 + target pair 20 + predecessor
   // pair 40 + migrations pair 57 = 122)

/// The 55-byte numeric submission shared by the populated plan: metadata
/// (ids 0..3), the id-1 function_dependencies hole, the DropFunction
/// operations vector (op id 10, payload {0: "f"}), and the checksum.
/// PLAN_SUBMISSION_NUMERIC.len() = 55. Recount (1): 83 | 00 metadata 84
/// 00 a0 01 00 02 a0 03 01 (10) | 02 91 81 0a 81 00 a1"f" (8) | 03 dc 00 20
/// +32 (36) = 1+10+8+36 = 55. Recount (2): header 1 + metadata pair 10 +
/// operations pair 8 + checksum pair 36 = 55 bytes for const
/// PLAN_SUBMISSION_NUMERIC.
/// PLAN_SUBMISSION_NUMERIC_LEN: the 55-byte numeric submission length.
const PLAN_SUBMISSION_NUMERIC_LEN: usize = 55;
const PLAN_SUBMISSION_NUMERIC: &[u8] = &[
    0x83, 0x00, 0x84, 0x00, 0xa0, 0x01, 0x00, 0x02, 0xa0, 0x03, 0x01, 0x02, 0x91, 0x81, 0x0a, 0x81,
    0x00, 0xa1, b'f', 0x03, 0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
]; // 55 bytes

/// The retired named frame of the same populated plan, kept as a refusal stimulus.
const PLAN_POPULATED_NAMED: &[u8] = &[
    0x82, 0xa9, b'o', b'p', b'e', b'r', b'a', b't', b'i', b'o', b'n', 0xb7, b'a', b'p', b'p', b'l',
    b'i', b'c', b'a', b't', b'i', b'o', b'n', b'_', b's', b'c', b'h', b'e', b'm', b'a', b'_', b'p',
    b'l', b'a', b'n', 0xa7, b'p', b'a', b'y', b'l', b'o', b'a', b'd', 0x84, 0xb0, b'p', b'r', b'o',
    b't', b'o', b'c', b'o', b'l', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x01, 0xa6, b't',
    b'a', b'r', b'g', b'e', b't', 0x81, 0xb1, b'd', b'a', b't', b'a', b'b', b'a', b's', b'e', b'_',
    b'i', b'd', b'e', b'n', b't', b'i', b't', b'y', 0xb0, b'1', b'1', b'1', b'1', b'1', b'1', b'1',
    b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', 0xb4, b'e', b'x', b'p', b'e', b'c', b't',
    b'e', b'd', b'_', b'p', b'r', b'e', b'd', b'e', b'c', b'e', b's', b's', b'o', b'r', 0x82, 0xa7,
    b'o', b'r', b'd', b'i', b'n', b'a', b'l', 0x00, 0xa8, b'c', b'h', b'e', b'c', b'k', b's', b'u',
    b'm', 0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0xaa, b'm', b'i', b'g', b'r', b'a', b't', b'i', b'o', b'n', b's', 0x91,
    0x83, 0xa8, b'm', b'e', b't', b'a', b'd', b'a', b't', b'a', 0x84, 0xa2, b'i', b'd', 0xa0, 0xa7,
    b'o', b'r', b'd', b'i', b'n', b'a', b'l', 0x00, 0xac, b'd', b'i', b's', b'p', b'l', b'a', b'y',
    b'_', b'n', b'a', b'm', b'e', 0xa0, 0xb1, b'c', b'a', b'n', b'o', b'n', b'i', b'c', b'a', b'l',
    b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x01, 0xaa, b'o', b'p', b'e', b'r', b'a', b't',
    b'i', b'o', b'n', b's', 0x91, 0x82, 0xa9, b'o', b'p', b'e', b'r', b'a', b't', b'i', b'o', b'n',
    0xad, b'd', b'r', b'o', b'p', b'_', b'f', b'u', b'n', b'c', b't', b'i', b'o', b'n', 0xa7, b'p',
    b'a', b'y', b'l', b'o', b'a', b'd', 0x81, 0xad, b'd', b'r', b'o', b'p', b'_', b'f', b'u', b'n',
    b'c', b't', b'i', b'o', b'n', 0xa1, b'f', 0xa8, b'c', b'h', b'e', b'c', b'k', b's', b'u', b'm',
    0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00,
]; // 355 bytes
#[test]
fn schema_migration_plan_with_populated_submission_has_exact_bytes() {
    // The plan crosses the Submission boundary with ONE migration equal to
    // the apply golden's migration: metadata {id "", ordinal 0, display_name
    // "", canonical_version 1}, empty function_dependencies (the id-1
    // numeric hole), operations [DropFunction "f"] (op id 10, payload
    // {0: "f"}), checksum [0; 32].
    let mut plan = plan_request();
    plan.migrations = vec![apply_request().migration];
    let plan_op = SchemaMigrationAdminOp::ApplicationSchemaPlan(plan.clone());

    // Full numeric frame: 122 bytes (root 2 + protocol pair 2 + target 20
    // + predecessor 40 + migrations pair 57 with submission 55); recount
    // (1)/(2) live above const PLAN_POPULATED_NUMERIC.
    let numeric = wire_encode(&plan_op).unwrap();
    assert_eq!(numeric, PLAN_POPULATED_NUMERIC);
    assert_eq!(numeric.len(), PLAN_POPULATED_NUMERIC_LEN);
    // The declared 55-byte inner submission golden is asserted directly
    // against the real encoder for the exact migration the plan embeds.
    assert_eq!(
        wire_encode(&apply_request().migration).unwrap(),
        PLAN_SUBMISSION_NUMERIC
    );
    assert_eq!(PLAN_SUBMISSION_NUMERIC.len(), PLAN_SUBMISSION_NUMERIC_LEN);

    // Numeric roundtrip reconstructs the populated plan.
    assert_eq!(
        wire_decode::<SchemaMigrationAdminOp>(PLAN_POPULATED_NUMERIC).unwrap(),
        plan_op
    );

    // The named body is refused, strictly and through a plain deserializer.
    assert!(matches!(
        wire_decode::<SchemaMigrationAdminOp>(PLAN_POPULATED_NAMED),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<SchemaMigrationAdminOp>(PLAN_POPULATED_NAMED).is_err());
}

#[test]
fn schema_migration_plan_populated_rejects_malformed_frames() {
    let target = [
        0x01, 0x81, 0x00, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1',
        b'1', b'1', b'1', b'1', b'1',
    ];
    let predecessor = [
        0x02, 0x82, 0x01, 0x00, 0x02, 0xdc, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    fn reject(bytes: &[u8], expected: typed_error_contract::Expected) {
        let error = wire_decode::<SchemaMigrationAdminOp>(bytes)
            .expect_err("invalid frame unexpectedly decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
    }
    // Missing required `migrations` (id 3) -> Decode.
    let mut missing = vec![0x81, 0x01, 0x83, 0x00, 0x01];
    missing.extend_from_slice(&target);
    missing.extend_from_slice(&predecessor);
    reject(&missing, typed_error_contract::Expected::Decode);
    // Scalar payload where the PlanRequest map lives -> Decode.
    reject(&[0x81, 0x01, 0x07], typed_error_contract::Expected::Decode);
    // Positional payload array -> PositionalStruct (strict_ids.rs
    // positional rejection; not an `Expected` variant).
    let positional = [0x81, 0x01, 0x94, 0x01, 0x80, 0x80, 0x90];
    assert!(matches!(
        wire_decode::<SchemaMigrationAdminOp>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
    // A migration list whose element is a scalar, not a submission map.
    let mut bad_element = vec![0x81, 0x01, 0x84, 0x00, 0x01];
    bad_element.extend_from_slice(&target);
    bad_element.extend_from_slice(&predecessor);
    bad_element.extend_from_slice(&[0x03, 0x91, 0x01]);
    reject(&bad_element, typed_error_contract::Expected::Decode);
    // Unknown PlanRequest member id 4 (deny_unknown_fields) -> Decode.
    // CONTROL first: the same frame WITHOUT field id 4 (four PlanRequest
    // pairs, the proven 55-byte submission) decodes, so the reject below
    // can only come from the unknown member.
    let mut valid = vec![0x81, 0x01, 0x84, 0x00, 0x01];
    valid.extend_from_slice(&target);
    valid.extend_from_slice(&predecessor);
    valid.extend_from_slice(&[0x03, 0x91]);
    valid.extend_from_slice(PLAN_SUBMISSION_NUMERIC);
    wire_decode::<SchemaMigrationAdminOp>(&valid)
        .expect("the control frame without the unknown member decodes");
    let mut extra = vec![0x81, 0x01, 0x85, 0x00, 0x01];
    extra.extend_from_slice(&target);
    extra.extend_from_slice(&predecessor);
    extra.extend_from_slice(&[0x03, 0x91]);
    extra.extend_from_slice(PLAN_SUBMISSION_NUMERIC);
    extra.extend_from_slice(&[0x04, 0xc0]);
    reject(&extra, typed_error_contract::Expected::Decode);
}
