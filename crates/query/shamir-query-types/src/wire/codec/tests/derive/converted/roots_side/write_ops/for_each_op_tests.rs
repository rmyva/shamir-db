use crate::batch::{BatchLimits, BatchOp, BatchRequest, ForEachOp, QueryEntry};
use crate::filter::FilterValue;
use crate::filter::{FieldId, Filter, IdPath};
use crate::read::ReadQuery;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use shamir_collections::TMap;

/// The NESTED BatchRequest subframe under `ForEachOp.batch` (mirrors the
/// merged `roots_side/execute_oracle_tests.rs` FRAME C batch MINUS the §B
/// member-13 scope table): numeric OpSlot 0, member 0 id = fixint 0 (member
/// 1 `name` forbidden), retired member 12 OMITTED, and NO member 13 — a
/// nested batch inherits the enclosing scope table and must not re-declare
/// it (§B.6; the production `deserialize_nested` decoder refuses any member
/// 13 presence). The IsNull filter carries the NUMERIC IdPath [21] = 91 15,
/// never the old string key "active".
/// 80 bytes; recount: header(1) + id(2) + tx(2) + queries key(1) + slot(1) +
/// entry header(1) + op(2) + ReadQuery(15) + return_result(2) + when key(1) +
/// filter(6) + return_all(2) + limits key(1) + limits(41) = 80.
const EXECUTE_FRAME_C_BATCH: &[u8] = &[
    0x85, //
    0x00, 0x00, // id = 0 (U)
    0x02, 0xc2, //
    0x07, //
    0x81, 0x00, // numeric slot 0
    0x83, 0x00, 0x81, 0x00, //
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01,
    0xc2, // select
    0x01, 0xc3, //
    0x03, //
    0x81, 0x09, 0x81, 0x00, 0x91, 0x15, // FieldId(21) numeric IdPath
    0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
];

/// The BatchRequest value the copied subframe decodes to, reconstructed from
/// the EXISTING sample shape of `execute_oracle_tests.rs`: its `batch()`
/// helper (lines 150-166) with the single `when_entry()` alias "w"
/// (lines 123-130 + 113-121).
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

fn for_each(over: FilterValue) -> ForEachOp {
    ForEachOp {
        over,
        bind_row: crate::read::BindingSlot(0),
        batch: frame_c_batch_value(),
    }
}

#[test]
fn for_each_op_exact_numeric_bytes_cover_the_over_hole_shapes() {
    // Numeric ForEachOp: field ids 0 over, 1 bind_row, 2 batch (the
    // `for_each` wire rename only affects the NAMED key; the numeric form
    // uses the declaration index 2). The nested batch bytes are the EXISTING
    // execute FRAME C golden subframe, never a hand-invented frame.
    // Frame A: over = String("x") = {5: a"x"} (4 bytes).
    // 89 bytes; recount: 1 + 6 + 2 + 80 = 89.
    // Frame B: over = Param("p") = {12: {0: 1}} (6 bytes).
    // 90 bytes; recount: 1 + 8 + 2 + 80 = 90.
    let cases: [(ForEachOp, usize, &[u8]); 2] = [
        (
            for_each(FilterValue::String("x".into())),
            89,
            &[0x83, 0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0x00, 0x02],
        ),
        (
            for_each(FilterValue::Param {
                slot: crate::read::BindingSlot(1),
            }),
            90,
            &[0x83, 0x00, 0x81, 0x0c, 0x81, 0x00, 0x01, 0x01, 0x00, 0x02],
        ),
    ];
    assert_eq!(cases.len(), 2);
    for (value, len, prefix) in cases {
        // The exact design frame is built from the golden constants: prefix
        // (header + over + bind_row + batch key), then the §B FRAME C
        // subframe verbatim. The defective production encoder is never
        // consulted for the design bytes.
        let mut design = prefix.to_vec();
        design.extend_from_slice(EXECUTE_FRAME_C_BATCH);
        assert_eq!(design.len(), len, "hand-count mismatch");
        // POSITIVE DESIGN ORACLE (kept separate from the malformed-frame
        // refusals below): the exact §B nested-batch frame — with NO member
        // 13, because the nested batch inherits the outer scope table —
        // decodes through the production `ForEachOp` decoder.
        assert_eq!(
            wire_decode::<ForEachOp>(&design).unwrap(),
            value,
            "nested §B batch subframe must decode positively"
        );
        // Plain serde still emits the named outer map, but the strict
        // numeric wire decoder refuses it.
        let plain =
            rmp_serde::to_vec_named(&value).expect("plain serializer emits the named outer map");
        assert!(wire_decode::<ForEachOp>(&plain).is_err());
    }
    let named = [
        0x81, 0xa8, b'f', b'o', b'r', b'_', b'e', b'a', b'c', b'h', 0x80,
    ];
    assert!(rmp_serde::from_slice::<ForEachOp>(&named).is_err());
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<ForEachOp>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn for_each_op_rejects_frames_with_derived_decode_classes() {
    // PRODUCTION-VALID BASE: `wire_encode(frame_c_batch_value())` is the
    // exact nested §B subframe (no member 13 — nested batches inherit the
    // outer scope table), so it doubles as the positive base here.
    let batch_base = wire_encode(&frame_c_batch_value()).unwrap();
    // Over = String("x") prefix: 00 81 05 a1"x" 01 00 02 (8 bytes after the
    // struct map header).
    const STRING_PREFIX: &[u8] = &[0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0x00, 0x02];
    // Unknown member: declared ids are 0 over, 1 bind_row, 2 batch — id 3 is
    // UNDECLARED and the struct is deny_unknown_fields -> Decode. The frame
    // carries the COMPLETE valid members and appends the undeclared
    // {3: nil} pair (header grows 0x83 -> 0x84): 1 + 8 + batch + 2 bytes.
    let mut unknown = vec![0x84];
    unknown.extend_from_slice(STRING_PREFIX);
    unknown.extend_from_slice(&batch_base);
    unknown.extend_from_slice(&[0x03, 0xc0]);
    assert_eq!(
        unknown.len(),
        1 + STRING_PREFIX.len() + batch_base.len() + 2
    );
    assert_rejected(&unknown, Expected::Decode);
    // Wrong member type: string where numeric bind_row (id 1) lives. The
    // earlier members are valid: the map visits {0: over, 2: batch} first
    // and the wrong-typed id-1 string LAST (map order may put id 2 before
    // id 1) -> Decode (rmp-serde scalar type mismatch; the FK wrong-member
    // precedent). 1 + 6 + batch + 3 bytes:
    // 83 00 81 05 a1"x" 02 <batch> 01 a1"p".
    let mut wrong_bind = vec![0x83];
    wrong_bind.extend_from_slice(&[0x00, 0x81, 0x05, 0xa1, b'x', 0x02]);
    wrong_bind.extend_from_slice(&batch_base);
    wrong_bind.extend_from_slice(&[0x01, 0xa1, b'p']);
    assert_eq!(wrong_bind.len(), 1 + 6 + batch_base.len() + 3);
    assert_rejected(&wrong_bind, Expected::Decode);
    // Trailing bytes after a valid frame -> Decode.
    let mut trailing = vec![0x83];
    trailing.extend_from_slice(STRING_PREFIX);
    trailing.extend_from_slice(&batch_base);
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // A scalar where the struct map is expected -> Decode.
    assert_rejected(&[0xc0], Expected::Decode);
}
