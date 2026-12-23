use crate::call::CallOp;
use crate::read::filter::FilterValue;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};

// ---------------------------------------------------------------------------
// CallOp — field ids: 0 call, 1 params (skip when empty), 2 repo (default fn).
// ---------------------------------------------------------------------------

// 16 bytes; recount 1: 1 header + 4 (key + "fn") + 5 (key + [param]) + 6
// (key + "main"); recount 2: 16 tokens from the literal.
const CALL_FULL: &[u8] = &[
    0x83, 0x00, 0xa2, b'f', b'n', 0x01, 0x91, 0x81, 0x02, 0x07, 0x02, 0xa4, b'm', b'a', b'i', b'n',
];

#[test]
fn call_op_full_frame_exact_bytes_round_trip_and_plain_serde() {
    let value = CallOp {
        call: "fn".into(),
        params: vec![FilterValue::Int(7)],
        repo: "main".into(),
    };
    assert_eq!(wire_encode(&value).unwrap(), CALL_FULL);
    assert_eq!(wire_decode::<CallOp>(CALL_FULL).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(rmp_serde::from_slice::<CallOp>(&named).unwrap(), value);
    assert_eq!(
        rmp_serde::to_vec_named(&rmp_serde::from_slice::<CallOp>(&named).unwrap()).unwrap(),
        named
    );
}

#[test]
fn call_op_skip_hole_and_defaults_decode() {
    let value = CallOp {
        call: "fn".into(),
        params: Vec::new(),
        repo: "main".into(),
    };
    // Empty params skipped: serde_derive 1.0.229 counts only the two emitted
    // fields (ser.rs:348-360 conditional length), so the encoder writes the
    // CORRECT two-entry map {0: "fn", 2: "main"}; it decodes with params
    // defaulting to empty and re-encodes identically (canonical).
    // 11 bytes; recount 1: 1 header + 4 (key + "fn") + 6 (key + "main"); recount 2: token count.
    let no_params = [
        0x82, 0x00, 0xa2, b'f', b'n', 0x02, 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert_eq!(wire_encode(&value).unwrap(), &no_params[..]);
    let decoded = wire_decode::<CallOp>(&no_params).unwrap();
    assert_eq!(decoded, value);
    assert_eq!(decoded.params.len(), 0);
    assert_eq!(wire_encode(&decoded).unwrap(), &no_params[..]);
    // Hand frame {0: "fn", 1: [Int(7)]}: repo defaults to "main".
    // 10 bytes; recount 1: 1 + 3 + 1 + 4; recount 2: token count.
    let no_repo = [0x82, 0x00, 0xa2, b'f', b'n', 0x01, 0x91, 0x81, 0x02, 0x07];
    let decoded = wire_decode::<CallOp>(&no_repo).unwrap();
    assert_eq!(decoded.repo, "main");
}

#[test]
fn call_op_reject_frames_derive_their_classes_from_the_real_paths() {
    fn reject<T: serde::de::DeserializeOwned + std::fmt::Debug>(bytes: &[u8], expected: Expected) {
        let error = crate::wire::codec::wire_decode::<T>(bytes).expect_err("invalid frame decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?}: {error:?}, expected {expected:?}"
        );
    }
    // Undeclared member id 3 (declared ids 0..=2) -> Decode.
    reject::<CallOp>(
        &[
            0x84, 0x00, 0xa2, b'f', b'n', 0x01, 0x91, 0x81, 0x02, 0x07, 0x02, 0xa4, b'm', b'a',
            b'i', b'n', 0x03, 0x00,
        ],
        Expected::Decode,
    );
    // Wrong member type (integer where the call string) -> Decode.
    reject::<CallOp>(
        &[0x82, 0x00, 0x01, 0x02, 0xa4, b'm', b'a', b'i', b'n'],
        Expected::Decode,
    );
    // Trailing bytes -> Decode.
    reject::<CallOp>(&[CALL_FULL, &[0xff][..]].concat(), Expected::Decode);
    // Scalar where a struct map is expected -> Decode.
    reject::<CallOp>(&[0x01], Expected::Decode);
}

// Derive anchors: CallOp is ops/call/call_op.rs:25-38 (deny_unknown_fields;
// params skip-when-empty; repo default fn); indexed struct keys via
// wire/codec/indexed_keys.rs:74-97.
