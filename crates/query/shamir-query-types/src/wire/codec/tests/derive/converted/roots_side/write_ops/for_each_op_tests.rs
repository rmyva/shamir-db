use crate::batch::{BatchLimits, BatchOp, BatchRequest, ForEachOp, QueryEntry, ResultEncoding};
use crate::filter::FilterValue;
use crate::filter::{FieldId, Filter, IdPath};
use crate::read::ReadQuery;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use shamir_collections::TMap;

/// The BatchRequest subframe copied BYTE-FOR-BYTE from the existing numeric
/// execute golden: `roots_side/execute_oracle_tests.rs` fn `frame_c_numeric`
/// (lines 589-611), `frame_c_numeric()[11..]` — the full FRAME C batch
/// (82 bytes; root + Execute payload prefix is 11 bytes), keyed at numeric OpSlot 0.
/// existing goldens READ_QUERY_PLAIN_NUMERIC (298-300),
/// FILTER_IS_NULL_NUMERIC (304-306) and LIMITS_NUMERIC (207-219).
/// The IsNull filter carries the NUMERIC IdPath [21] = 91 15, never the old
/// string key "active".
/// 82 bytes; recount 1: 1+2+2+1+2+4+14+2+1+6+3+41+2 = 81 body + 1 header =
/// 82; recount 2: the copied list holds 82 entries and the reconstructed
/// value below must encode back to exactly these bytes.
const EXECUTE_FRAME_C_BATCH: &[u8] = &[
    0x86, //
    0x00, 0xc0, //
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
    0x0c, 0x00,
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
        result_encoding: ResultEncoding::Name,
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
    // 91 bytes; recount: 1 + 6 + 2 + 82 = 91.
    // Frame B: over = Param("p") = {12: {0: a"p"}} (6 bytes).
    // 92 bytes; recount: 1 + 8 + 2 + 82 = 92.
    let cases: [(ForEachOp, usize, &[u8]); 2] = [
        (
            for_each(FilterValue::String("x".into())),
            91,
            &[0x83, 0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0x00, 0x02],
        ),
        (
            for_each(FilterValue::Param {
                slot: crate::read::BindingSlot(1),
            }),
            92,
            &[0x83, 0x00, 0x81, 0x0c, 0x81, 0x00, 0x01, 0x01, 0x00, 0x02],
        ),
    ];
    assert_eq!(cases.len(), 2);
    for (value, len, prefix) in cases {
        let golden = wire_encode(&value).unwrap();
        // Prefix (header + over + bind_row + batch key), then the golden
        // FRAME C batch subframe verbatim.
        assert_eq!(&golden[..prefix.len()], prefix);
        assert_eq!(&golden[prefix.len()..], EXECUTE_FRAME_C_BATCH);
        assert_eq!(golden.len(), len, "hand-count mismatch");
        assert_eq!(wire_decode::<ForEachOp>(&golden).unwrap(), value);
        // Named form is refused because its nested batch contains numeric-only slots.
        assert!(rmp_serde::to_vec_named(&value).is_err());
        assert!(!is_wire_mode());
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
    assert!(!is_wire_mode(), "wire mode must be restored after errors");
}

#[test]
fn for_each_op_rejects_frames_with_derived_decode_classes() {
    // Unknown member: declared ids are 0 over, 1 bind_row, 2 batch — id 3 is
    // UNDECLARED and the struct is deny_unknown_fields -> Decode. The frame
    // carries the COMPLETE valid members (0 over, 1 bind_row, 2 batch = the
    // FRAME C golden with the numeric IdPath [21]) and only appends the
    // undeclared {3: nil} pair (header grows 0x83 -> 0x84): 1 + 8 + 82 + 2
    // = 93 bytes (rederived by hand from the corrected 82-byte subframe;
    // the earlier "101" assumed the retired string-keyed filter and the
    // miscounted 89-byte body).
    let mut unknown = vec![0x84];
    unknown.extend_from_slice(&[0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0x00, 0x02]);
    unknown.extend_from_slice(EXECUTE_FRAME_C_BATCH);
    unknown.extend_from_slice(&[0x03, 0xc0]);
    assert_eq!(unknown.len(), 93);
    assert_rejected(&unknown, Expected::Decode);
    // Wrong member type: string where numeric bind_row (id 1) lives. The
    // earlier members are valid: the map visits {0: over, 2: batch} first
    // and the wrong-typed id-1 string LAST (map order may put id 2 before
    // id 1) -> Decode (rmp-serde scalar type mismatch; the FK wrong-member
    // precedent). 1 + 6 + 90 + 3 = 100 bytes:
    // 83 00 81 05 a1"x" 02 <batch> 01 a1"p".
    let mut wrong_bind = vec![0x83];
    wrong_bind.extend_from_slice(&[0x00, 0x81, 0x05, 0xa1, b'x', 0x02]);
    wrong_bind.extend_from_slice(EXECUTE_FRAME_C_BATCH);
    wrong_bind.extend_from_slice(&[0x01, 0xa1, b'p']);
    assert_eq!(wrong_bind.len(), 92);
    assert_rejected(&wrong_bind, Expected::Decode);
    // Trailing bytes after a valid frame -> Decode.
    let mut trailing = vec![0x83];
    trailing.extend_from_slice(&[0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0x00, 0x02]);
    trailing.extend_from_slice(EXECUTE_FRAME_C_BATCH);
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // A scalar where the struct map is expected -> Decode.
    assert_rejected(&[0xc0], Expected::Decode);
}
