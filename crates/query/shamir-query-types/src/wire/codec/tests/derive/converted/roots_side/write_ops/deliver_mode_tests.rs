use crate::batch::{BatchLimits, BatchOp, BatchRequest, QueryEntry, SubBatchOp};
use crate::call::CallOp;
use crate::filter::{FieldId, Filter, FilterValue, IdPath};
use crate::read::ReadQuery;
use crate::subscribe::DeliverMode;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use shamir_collections::TMap;

/// The NESTED BatchRequest subframe under `DeliverMode::Batch` (mirrors the
/// merged `roots_side/execute_oracle_tests.rs` FRAME C batch MINUS the §B
/// member-13 scope table): numeric field IDs and slot 0, member 0 id =
/// fixint 0 (member 1 `name` is forbidden and never written), limits at 10,
/// retired member 12 OMITTED, and NO member 13 — a nested batch inherits the
/// enclosing scope table and must not re-declare it (§B.6; the production
/// `deserialize_nested` decoder refuses any member-13 presence).
/// `wire_decode` of these bytes is the positive design oracle below.
/// Recount: 1 header + 2 (id) + 2 (tx) + 1 (queries key) + 2 (slot) +
/// 4 (entry header) + 15 (select row) + 2 (return_result) + 1 (when key) +
/// 6 (IsNull filter) + 2 (return_all) + 1 (limits key) + 41 (limits) = 80
/// bytes.
const EXECUTE_FRAME_C_BATCH: &[u8] = &[
    0x85, //
    0x00, 0x00, // id = 0 (U; member 1 name forbidden)
    0x02, 0xc2, //
    0x07, //
    0x81, 0x00, // numeric query slot 0 per §7
    0x83, 0x00, 0x81, 0x00, //
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01,
    0xc2, //
    0x01, 0xc3, //
    0x03, //
    0x81, 0x09, 0x81, 0x00, 0x91, 0x15, // FieldId(21) path [21] = 91 15
    0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
];
/// The BatchRequest value uses a sole read query at numeric OpSlot 0 per §7.
fn frame_c_batch_value() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(0),
        QueryEntry {
            op: BatchOp::Read(ReadQuery::new("users")),
            return_result: true,
            after: Vec::new(),
            when: Some(Filter::IsNull {
                field: crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(21).unwrap()]).unwrap(),
                ),
            }),
            abort_on_skip: false,
        },
    );
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries,
        return_all: false,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: TMap::default(),
        // Nested batch: scopes are inherited from the enclosing batch
        // (§B.6) — the typed table stays empty so member 13 is never
        // re-declared by this subframe.
        scopes: Vec::new(),
    }
}

#[test]
fn deliver_mode_variants_have_exact_numeric_bytes() {
    // Unit variants: bare declaration ids (Records 0, Keys 1).
    // 1 byte each; recount: the bare byte IS the whole frame.
    assert_eq!(wire_encode(&DeliverMode::Records).unwrap(), &[0x00]);
    assert_eq!(wire_encode(&DeliverMode::Keys).unwrap(), &[0x01]);
    assert_eq!(
        wire_decode::<DeliverMode>(&[0x00]).unwrap(),
        DeliverMode::Records
    );
    assert_eq!(
        wire_decode::<DeliverMode>(&[0x01]).unwrap(),
        DeliverMode::Keys
    );

    // Newtype Batch: {2: {0: <EXECUTE_FRAME_C_BATCH>}}; 84 bytes total.
    // POSITIVE DESIGN ORACLE (kept separate from the malformed-frame
    // refusals below): the exact §B nested-batch frame — with NO member 13,
    // because the nested batch inherits the outer scope table — decodes
    // through the production decoder.
    assert_eq!(
        wire_decode::<BatchRequest>(EXECUTE_FRAME_C_BATCH).unwrap(),
        frame_c_batch_value(),
        "nested §B batch subframe must decode positively"
    );
    assert_eq!(EXECUTE_FRAME_C_BATCH.len(), 80);
    let sub = SubBatchOp {
        batch: frame_c_batch_value(),
        bind: TMap::default(),
    };
    // Typed-shape check only (no wire): the nested batch value is the
    // production DTO reconstruction of the design subframe.
    assert_eq!(sub.batch, frame_c_batch_value());
    // The DeliverMode::Batch frame wraps the nested §B subframe bytes
    // verbatim (variant {2: {0: <EXECUTE_FRAME_C_BATCH>}}).
    let batch_frame = [
        &[0x81u8, 0x02][..],
        &[0x81, 0x00][..],
        EXECUTE_FRAME_C_BATCH,
    ]
    .concat();
    assert_eq!(batch_frame.len(), 84, "2 + 2 + 80");
    // Same positive design oracle for the whole DeliverMode::Batch frame
    // (valid-positive expectation, kept separate from the malformed-frame
    // refusals).
    assert!(
        wire_decode::<DeliverMode>(&batch_frame).is_ok(),
        "DeliverMode::Batch must decode the nested §B subframe"
    );
    // DeliverMode::Call is deliberately NOT pinned here: no existing
    // `converted/` oracle supplies exact CallOp payload bytes, and inventing
    // them is forbidden — the case is reported as unpinned.
    assert!(!is_wire_mode());
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<DeliverMode>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
    assert!(!is_wire_mode(), "wire mode must be restored after errors");
}

#[test]
fn deliver_mode_enum_rejects_frames_with_derived_decode_classes() {
    // `DeliverMode` is a PLAIN derived enum WITHOUT the `WireCodec` derive:
    // it goes through `wire_encode`/`wire_decode` over plain serde + plain
    // rmp-serde `Deserialize`. Per the binding lessons of this round (and
    // the direct precedent of `ddl_side/ddl_op_kind_tests.rs` lines 237-249,
    // the same derive shape): a STRING or SIGNED identifier at the
    // enum-identifier position is `InvalidIdentifier` (`strict_ids.rs`),
    // and an unknown unsigned variant index, an empty enum map, a bare
    // payload id and a second enum-map entry are ALL `Decode` (plain
    // rmp-serde `decode.rs` enum handling).
    // String identifier -> InvalidIdentifier (line 239 precedent).
    assert_rejected(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    // Signed identifier -> InvalidIdentifier (line 240 precedent).
    assert_rejected(&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier);
    // Unknown unsigned index 4 (0..3 are declared) -> Decode (line 238).
    assert_rejected(&[0x81, 0x04, 0xc0], Expected::Decode);
    // Empty enum map -> Decode (line 241).
    assert_rejected(&[0x80], Expected::Decode);
    // Bare id of a PAYLOAD variant (2 Batch, 3 Call) -> Decode (line 242).
    assert_rejected(&[0x02], Expected::Decode);
    assert_rejected(&[0x03], Expected::Decode);
    // Second enum-map entry -> Decode (line 243).
    assert_rejected(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::Decode);
    // Wrong payload type: nil where the SubBatchOp struct map lives -> Decode
    // (line 244).
    assert_rejected(&[0x81, 0x02, 0xc0], Expected::Decode);
}

// ---------------------------------------------------------------------------
// DeliverMode::Call (variant id 3) — exact bytes against the real encoder.
// `CallOp` is a plain derived struct (`ops/call/call_op.rs`, ids 0 call,
// 1 params (skip-empty), 2 repo), so the numeric payload is an indexed map
// and the named payload is the string-keyed map; `DeliverMode` itself is a
// plain derived enum, so the numeric frame is the one-entry map {3: payload}
// and the named frame is {"call": payload}.
// ---------------------------------------------------------------------------

#[test]
fn deliver_mode_call_numeric_bytes_and_named_refusal() {
    // Plain call, empty params (id-1 hole), default repo written explicitly:
    // CALL_NUMERIC.len() = 13. Recount (1): 81 03 | 82 | 00 a2"fn" | 02
    // a4"main" = 2+1+4+6 = 13. Recount (2): root map + variant id 3 +
    // payload map header + three pairs = 1+1+1+4+6 = 13 bytes for const
    // CALL_NUMERIC.
    const CALL_NUMERIC_LEN: usize = 13;
    let call = CallOp {
        call: "fn".into(),
        params: Vec::new(),
        repo: "main".into(),
    };
    const CALL_NUMERIC: &[u8] = &[
        0x81, 0x03, 0x82, 0x00, 0xa2, b'f', b'n', 0x02, 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert_eq!(
        wire_encode(&DeliverMode::Call(call.clone())).unwrap(),
        CALL_NUMERIC
    );
    assert_eq!(CALL_NUMERIC.len(), CALL_NUMERIC_LEN);
    assert_eq!(
        wire_decode::<DeliverMode>(CALL_NUMERIC).unwrap(),
        DeliverMode::Call(call.clone())
    );

    // The id-1 hole (params skipped): CALL_HOLE is 7 bytes; recount (1):
    // 81 03 81 00 a2"fn" = 2+1+1+3 = 7; recount (2): root map + id + payload
    // map header + one pair = 7 bytes for const CALL_HOLE.
    const CALL_HOLE_LEN: usize = 7;
    const CALL_HOLE: &[u8] = &[0x81, 0x03, 0x81, 0x00, 0xa2, b'f', b'n'];
    let decoded = wire_decode::<DeliverMode>(CALL_HOLE).unwrap();
    assert_eq!(CALL_HOLE.len(), CALL_HOLE_LEN);
    assert_eq!(decoded, DeliverMode::Call(call.clone()));
    assert_eq!(wire_encode(&decoded).unwrap(), CALL_NUMERIC);

    // The FIELD-FREE Call (empty params, id-1 hole) legitimately admits its
    // named encoding, and the local named frame decodes: NO refusal is
    // asserted for it in either codec. The named legacy refusal is pinned
    // only on the FIELD-BEARING params Call below, exclusively through the
    // NUMERIC wire decoder (the CALL_PARAMS_NAMED stimulus with the
    // fixint 07 text/newtype field target).

    // Call WITH one positional parameter (FilterValue::Int(7) -> {2: 7}):
    // params id 1 is filled; CALL_PARAMS_NUMERIC.len() = 18. Recount (1):
    // 81 03 | 83 | 00 a2"fn" | 01 91 81 02 07 | 02 a4"main" = 2+1+4+5+6 =
    // 18. Recount (2): root 2 + payload header 1 + call pair 4 + params
    // pair 5 + repo pair 6 = 18 bytes for const CALL_PARAMS_NUMERIC.
    let call_params = CallOp {
        params: vec![FilterValue::Int(7)],
        ..call.clone()
    };
    const CALL_PARAMS_NUMERIC_LEN: usize = 18;
    const CALL_PARAMS_NUMERIC: &[u8] = &[
        0x81, 0x03, 0x83, 0x00, 0xa2, b'f', b'n', 0x01, 0x91, 0x81, 0x02, 0x07, 0x02, 0xa4, b'm',
        b'a', b'i', b'n',
    ];
    assert_eq!(
        wire_encode(&DeliverMode::Call(call_params.clone())).unwrap(),
        CALL_PARAMS_NUMERIC
    );
    assert_eq!(CALL_PARAMS_NUMERIC.len(), CALL_PARAMS_NUMERIC_LEN);
    assert_eq!(
        wire_decode::<DeliverMode>(CALL_PARAMS_NUMERIC).unwrap(),
        DeliverMode::Call(call_params.clone())
    );

    // DeliverMode itself is an ungated plain enum: the named codec still
    // serializes it, but the strict numeric decoder refuses the named bytes.
    let named_bytes = rmp_serde::to_vec_named(&DeliverMode::Call(call_params.clone()))
        .expect("named encode of the plain enum succeeds");
    assert!(
        wire_decode::<DeliverMode>(&named_bytes).is_err(),
        "named DeliverMode bytes must not decode on the numeric wire"
    );
    // Proper named bytes: `FilterValue::Int(7)` names serialize as the bare
    // fixint 07 (newtype payload, no array wrapper), matching the named
    // SubAction/SetProfile precedent.
    const CALL_PARAMS_NAMED: &[u8] = &[
        0x81, 0xa4, b'c', b'a', b'l', b'l', 0x83, 0xa4, b'c', b'a', b'l', b'l', 0xa2, b'f', b'n',
        0xa6, b'p', b'a', b'r', b'a', b'm', b's', 0x07, 0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm',
        b'a', b'i', b'n',
    ];
    // The named codec still decodes its own plain-enum bytes to the same
    // value; only the numeric wire refuses them.
    assert_eq!(
        rmp_serde::from_slice::<DeliverMode>(CALL_PARAMS_NAMED).unwrap(),
        DeliverMode::Call(call_params)
    );
    // Same refusal stimulus through the numeric wire decoder.
    assert!(wire_decode::<DeliverMode>(CALL_PARAMS_NAMED).is_err());
    assert!(!is_wire_mode());
}

#[test]
fn deliver_mode_call_rejects_malformed_payloads_with_typed_errors() {
    fn reject(bytes: &[u8], expected: Expected) {
        let error =
            wire_decode::<DeliverMode>(bytes).expect_err("invalid frame unexpectedly decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
        assert!(!is_wire_mode(), "wire mode must be restored after errors");
    }
    // Undeclared CallOp member id 3 (deny_unknown_fields) -> Decode.
    reject(
        &[
            0x81, 0x03, 0x84, 0x00, 0xa2, b'f', b'n', 0x01, 0x90, 0x02, 0xa4, b'm', b'a', b'i',
            b'n', 0x03, 0x00,
        ],
        Expected::Decode,
    );
    // Wrong member type (integer where the `call` string lives) -> Decode.
    reject(
        &[
            0x81, 0x03, 0x82, 0x00, 0x07, 0x02, 0xa4, b'm', b'a', b'i', b'n',
        ],
        Expected::Decode,
    );
    // Scalar payload where the CallOp struct map lives -> Decode.
    reject(&[0x81, 0x03, 0x07], Expected::Decode);
    // Nil payload -> Decode.
    reject(&[0x81, 0x03, 0xc0], Expected::Decode);
    // Positional (array) payload where the struct map lives ->
    // PositionalStruct (strict_ids.rs positional rejection; not an
    // `Expected` variant).
    let positional = [
        0x81, 0x03, 0x92, 0xa2, b'f', b'n', 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert!(matches!(
        wire_decode::<DeliverMode>(&positional),
        Err(crate::wire::codec::StrictIdsError::PositionalStruct)
    ));
    assert!(!is_wire_mode());
}
