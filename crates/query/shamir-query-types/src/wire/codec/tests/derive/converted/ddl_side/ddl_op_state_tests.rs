use crate::read::DdlOpState;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DdlOpStateTwin {
    InProgress,
    Succeeded { completed_at: u64 },
    SucceededViaCrashRecovery { completed_at_restart: u64 },
    Failed { fault: crate::wire::WireFault },
    Unknown,
}

// Hand-derived wire maps use outer {variant_id: payload_map}; the payload uses field id 0.
// 5 bytes; recount 1: four-byte map/id prefix + fixint(1) = 5; recount 2: outer pair(2) + payload pair(2) + integer(1) = 5.
const SUCCEEDED_0: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0x00];
// 5 bytes; recount 1: four-byte map/id prefix + fixint(1) = 5; recount 2: outer pair(2) + payload pair(2) + integer(1) = 5.
const SUCCEEDED_127: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0x7f];
// 6 bytes; recount 1: four-byte map/id prefix + uint8(2) = 6; recount 2: outer pair(2) + payload pair(2) + integer(2) = 6.
const SUCCEEDED_128: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0xcc, 0x80];
// 6 bytes; recount 1: four-byte map/id prefix + uint8(2) = 6; recount 2: outer pair(2) + payload pair(2) + integer(2) = 6.
const SUCCEEDED_255: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0xcc, 0xff];
// 7 bytes; recount 1: four-byte map/id prefix + uint16(3) = 7; recount 2: outer pair(2) + payload pair(2) + integer(3) = 7.
const SUCCEEDED_256: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0xcd, 0x01, 0x00];
// 7 bytes; recount 1: four-byte map/id prefix + uint16(3) = 7; recount 2: outer pair(2) + payload pair(2) + integer(3) = 7.
const SUCCEEDED_65535: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0xcd, 0xff, 0xff];
// 9 bytes; recount 1: four-byte map/id prefix + uint32(5) = 9; recount 2: outer pair(2) + payload pair(2) + integer(5) = 9.
const SUCCEEDED_65536: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0xce, 0x00, 0x01, 0x00, 0x00];
// 9 bytes; recount 1: four-byte map/id prefix + uint32(5) = 9; recount 2: outer pair(2) + payload pair(2) + integer(5) = 9.
const SUCCEEDED_U32_MAX: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0xce, 0xff, 0xff, 0xff, 0xff];
// 13 bytes; recount 1: four-byte map/id prefix + uint64(9) = 13; recount 2: outer pair(2) + payload pair(2) + integer(9) = 13.
const SUCCEEDED_U32_PLUS_ONE: &[u8] = &[
    0x81, 0x01, 0x81, 0x00, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
];
// 13 bytes; recount 1: four-byte map/id prefix + uint64(9) = 13; recount 2: outer pair(2) + payload pair(2) + integer(9) = 13.
const SUCCEEDED_U64_MAX: &[u8] = &[
    0x81, 0x01, 0x81, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

// 5 bytes; recount 1: four-byte map/id prefix + fixint(1) = 5; recount 2: outer pair(2) + payload pair(2) + integer(1) = 5.
const RECOVERY_0: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0x00];
// 5 bytes; recount 1: four-byte map/id prefix + fixint(1) = 5; recount 2: outer pair(2) + payload pair(2) + integer(1) = 5.
const RECOVERY_127: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0x7f];
// 6 bytes; recount 1: four-byte map/id prefix + uint8(2) = 6; recount 2: outer pair(2) + payload pair(2) + integer(2) = 6.
const RECOVERY_128: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0xcc, 0x80];
// 6 bytes; recount 1: four-byte map/id prefix + uint8(2) = 6; recount 2: outer pair(2) + payload pair(2) + integer(2) = 6.
const RECOVERY_255: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0xcc, 0xff];
// 7 bytes; recount 1: four-byte map/id prefix + uint16(3) = 7; recount 2: outer pair(2) + payload pair(2) + integer(3) = 7.
const RECOVERY_256: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0xcd, 0x01, 0x00];
// 7 bytes; recount 1: four-byte map/id prefix + uint16(3) = 7; recount 2: outer pair(2) + payload pair(2) + integer(3) = 7.
const RECOVERY_65535: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0xcd, 0xff, 0xff];
// 9 bytes; recount 1: four-byte map/id prefix + uint32(5) = 9; recount 2: outer pair(2) + payload pair(2) + integer(5) = 9.
const RECOVERY_65536: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0xce, 0x00, 0x01, 0x00, 0x00];
// 9 bytes; recount 1: four-byte map/id prefix + uint32(5) = 9; recount 2: outer pair(2) + payload pair(2) + integer(5) = 9.
const RECOVERY_U32_MAX: &[u8] = &[0x81, 0x02, 0x81, 0x00, 0xce, 0xff, 0xff, 0xff, 0xff];
// 13 bytes; recount 1: four-byte map/id prefix + uint64(9) = 13; recount 2: outer pair(2) + payload pair(2) + integer(9) = 13.
const RECOVERY_U32_PLUS_ONE: &[u8] = &[
    0x81, 0x02, 0x81, 0x00, 0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
];
// 13 bytes; recount 1: four-byte map/id prefix + uint64(9) = 13; recount 2: outer pair(2) + payload pair(2) + integer(9) = 13.
const RECOVERY_U64_MAX: &[u8] = &[
    0x81, 0x02, 0x81, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

// One byte; recount 1: bare id 0 is a fixint; recount 2: exactly one MessagePack token.
const IN_PROGRESS: &[u8] = &[0x00];
// One byte; recount 1: bare id 4 is a fixint; recount 2: exactly one MessagePack token.
const UNKNOWN: &[u8] = &[0x04];

// Rejections observed through the plain-Serde indexed-map decode path.
// 4 bytes; recount 1: header + string key(2) + nil = 4; recount 2: 1 + 2 + 1 = 4.
const STRING_IDENTIFIER: &[u8] = &[0x81, 0xa1, b'x', 0xc0];
// 4 bytes; recount 1: header + signed-int8(2) + nil = 4; recount 2: 1 + 2 + 1 = 4.
const SIGNED_IDENTIFIER: &[u8] = &[0x81, 0xd0, 0x00, 0xc0];
// 6 bytes; recount 1: outer pair(2) + payload pair(2) + str marker/data(2) = 6; recount 2: two map/id prefixes(4) + string(2) = 6.
const WRONG_MEMBER_TYPE: &[u8] = &[0x81, 0x01, 0x81, 0x00, 0xa1, b'x'];
// 2 bytes; recount 1: unit id + trailing byte = 2; recount 2: two MessagePack tokens = 2.
const TRAILING_BYTES: &[u8] = &[0x00, 0xff];
// 3 bytes; recount 1: outer map header + variant id + scalar payload = 3; recount 2: outer pair(2) + scalar(1) = 3.
const SCALAR_FOR_STRUCT: &[u8] = &[0x81, 0x01, 0x00];

fn assert_oracle(value: DdlOpState, twin: DdlOpStateTwin, expected: &[u8]) {
    let numeric = wire_encode(&value).unwrap();
    assert_eq!(numeric, expected);
    let decoded = wire_decode::<DdlOpState>(expected).unwrap();
    assert_eq!(decoded, value);
    assert_eq!(wire_encode(&decoded).unwrap(), expected);

    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(rmp_serde::from_slice::<DdlOpState>(&named).unwrap(), value);
    let twin_decoded = rmp_serde::from_slice::<DdlOpStateTwin>(&named).unwrap();
    assert_eq!(twin_decoded, twin);
    assert_eq!(rmp_serde::to_vec_named(&twin_decoded).unwrap(), named);
}

fn assert_succeeded(completed_at: u64, expected: &[u8]) {
    assert_oracle(
        DdlOpState::Succeeded { completed_at },
        DdlOpStateTwin::Succeeded { completed_at },
        expected,
    );
}

fn assert_recovered(completed_at_restart: u64, expected: &[u8]) {
    assert_oracle(
        DdlOpState::SucceededViaCrashRecovery {
            completed_at_restart,
        },
        DdlOpStateTwin::SucceededViaCrashRecovery {
            completed_at_restart,
        },
        expected,
    );
}

#[test]
fn ddl_op_state_variants_and_u64_boundaries_have_exact_numeric_and_named_oracles() {
    let succeeded = [
        (0, SUCCEEDED_0),
        (127, SUCCEEDED_127),
        (128, SUCCEEDED_128),
        (255, SUCCEEDED_255),
        (256, SUCCEEDED_256),
        (65_535, SUCCEEDED_65535),
        (65_536, SUCCEEDED_65536),
        (4_294_967_295, SUCCEEDED_U32_MAX),
        (4_294_967_296, SUCCEEDED_U32_PLUS_ONE),
        (u64::MAX, SUCCEEDED_U64_MAX),
    ];
    for (value, expected) in succeeded {
        assert_succeeded(value, expected);
    }

    let recovered = [
        (0, RECOVERY_0),
        (127, RECOVERY_127),
        (128, RECOVERY_128),
        (255, RECOVERY_255),
        (256, RECOVERY_256),
        (65_535, RECOVERY_65535),
        (65_536, RECOVERY_65536),
        (4_294_967_295, RECOVERY_U32_MAX),
        (4_294_967_296, RECOVERY_U32_PLUS_ONE),
        (u64::MAX, RECOVERY_U64_MAX),
    ];
    for (value, expected) in recovered {
        assert_recovered(value, expected);
    }

    // Unit variants are bare ids; Failed is a one-field struct payload.
    assert_oracle(
        DdlOpState::InProgress,
        DdlOpStateTwin::InProgress,
        IN_PROGRESS,
    );
    assert_oracle(DdlOpState::Unknown, DdlOpStateTwin::Unknown, UNKNOWN);
    // 9 bytes; recount 1: four-byte map/id prefix + str4 marker/data = 9; recount 2: outer pair(2) + payload pair(2) + string(5) = 9.
    const FAILED: &[u8] = &[0x81, 0x03, 0x81, 0x00, 0x81, 0x00, 0x0a];
    assert_oracle(
        DdlOpState::Failed {
            fault: crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
        },
        DdlOpStateTwin::Failed {
            fault: crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
        },
        FAILED,
    );
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<DdlOpState>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

// 3 bytes; recount 1: outer map/id (2) + nil payload (1); recount 2: map header + variant id + nil = 3.
const UNKNOWN_VARIANT: &[u8] = &[0x81, 0x05, 0xc0];
// One byte; recount 1: empty map header; recount 2: one MessagePack token.
const EMPTY_MAP: &[u8] = &[0x80];
// One byte; recount 1: bare payload variant id 1 is a fixint; recount 2: one MessagePack token.
const BARE_PAYLOAD_ID: &[u8] = &[0x01];
// 5 bytes; recount 1: two-entry map header + first id/nil + second id/nil; recount 2: 1 + 2 + 2 = 5.
const SECOND_ENTRY: &[u8] = &[0x82, 0x00, 0xc0, 0x01, 0xc0];

#[test]
fn ddl_op_state_rejects_frames_with_plain_serde_decode_classes() {
    assert_rejected(UNKNOWN_VARIANT, Expected::Decode);
    assert_rejected(STRING_IDENTIFIER, Expected::InvalidIdentifier);
    assert_rejected(SIGNED_IDENTIFIER, Expected::InvalidIdentifier);
    assert_rejected(EMPTY_MAP, Expected::Decode);
    assert_rejected(BARE_PAYLOAD_ID, Expected::Decode);
    assert_rejected(SECOND_ENTRY, Expected::Decode);
    assert_rejected(WRONG_MEMBER_TYPE, Expected::Decode);
    assert_rejected(TRAILING_BYTES, Expected::Decode);
    assert_rejected(SCALAR_FOR_STRUCT, Expected::Decode);
}
