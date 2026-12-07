use crate::read::QueryRecord;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::InsertedRecord;
use serde_bytes::ByteBuf;
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

// QueryRecord's serde is hand-written (read/core/query_record.rs:58-159):
// Serialize is a pure passthrough — Direct -> QueryValue::serialize,
// Inserted -> InsertedRecord::serialize, IdBytes -> ByteBuf (msgpack `bin`);
// Deserialize uses `deserialize_any`, routing msgpack `bin` to `IdBytes` and
// every other self-describing value to `Direct(QueryValue)`. Consequence:
// `Direct(QueryValue::Bin(..))` encodes as `bin` (bin8) but those same bytes
// decode to `IdBytes`, so the Bin slot is pinned encode-only below while the
// six non-bin Direct slots round-trip. There are no struct member keys to
// index, so numeric (wire) and named bytes are byte-identical for every
// slot — asserted per case below. Slots pinned: Int, Null, Str, F64, List,
// Map round-trip plus Bin encode-only and the IdBytes bin form; Big, Dec
// and Set stay unpinned (no sourced golden exists for their encoder output
// in this crate's oracles, so they are left unpinned rather than guessed).

#[test]
fn query_record_direct_slots_have_identical_numeric_and_named_bytes() {
    // Direct slots and their exact passthrough bytes:
    // Int -> bare positive fixint 0x07; Null -> nil 0xc0; Str -> fixstr;
    // F64 -> 0xcb + 8 bytes; List -> fixarray; Map -> fixmap with a plain
    // string key (see tagged/pagination_tests.rs and
    // tagged/query_value_parity_tests.rs for the same slot encodings).
    // Direct(Bin) is pinned separately below: its bin8 bytes decode to
    // IdBytes, not back to Direct(Bin).
    let cases: [(QueryRecord, &[u8]); 6] = [
        (QueryRecord::Direct(QueryValue::Int(7)), &[0x07]),
        (QueryRecord::Direct(QueryValue::Null), &[0xc0]),
        (
            QueryRecord::Direct(QueryValue::Str("x".into())),
            &[0xa1, b'x'],
        ),
        (
            QueryRecord::Direct(QueryValue::F64(2.0)),
            &[0xcb, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
        (
            QueryRecord::Direct(QueryValue::List(vec![QueryValue::Null])),
            &[0x91, 0xc0],
        ),
        (
            {
                let mut map = TMap::default();
                map.insert("a".to_string(), QueryValue::Int(1));
                QueryRecord::Direct(QueryValue::Map(map))
            },
            &[0x81, 0xa1, b'a', 0x01],
        ),
    ];
    for (value, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<QueryRecord>(golden).unwrap(), value);
        // Named mode re-emits the identical bytes (passthrough, no keys).
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), golden);
        assert_eq!(rmp_serde::from_slice::<QueryRecord>(golden).unwrap(), value);
    }
    assert!(!crate::wire::codec::is_wire_mode());

    // Direct(Bin) encodes as bin8 in both modes, but the decoder routes
    // those bytes to IdBytes (query_record.rs:87-93), so the slot is pinned
    // encode-only here; the round-trip lives in
    // query_record_id_bytes_routes_bin_to_id_bytes below.
    let bin = QueryRecord::Direct(QueryValue::Bin(vec![1, 2]));
    assert_eq!(wire_encode(&bin).unwrap(), [0xc4, 0x02, 0x01, 0x02]);
    assert_eq!(
        rmp_serde::to_vec_named(&bin).unwrap(),
        [0xc4, 0x02, 0x01, 0x02]
    );
    let decoded = wire_decode::<QueryRecord>(&[0xc4, 0x02, 0x01, 0x02]).unwrap();
    assert_eq!(decoded, QueryRecord::IdBytes(ByteBuf::from(vec![1, 2])));
    // Non-vacuous: the same bytes do NOT come back as Direct(Bin).
    assert_ne!(decoded, bin);
    assert_eq!(
        rmp_serde::from_slice::<QueryRecord>(&[0xc4, 0x02, 0x01, 0x02]).unwrap(),
        QueryRecord::IdBytes(ByteBuf::from(vec![1, 2]))
    );
}

#[test]
fn query_record_id_bytes_routes_bin_to_id_bytes() {
    let value = QueryRecord::IdBytes(ByteBuf::from(vec![1, 2]));
    // ByteBuf serializes as msgpack `bin` (bin8) in both modes
    // (query_record.rs:63-65).
    assert_eq!(wire_encode(&value).unwrap(), [0xc4, 0x02, 0x01, 0x02]);
    assert_eq!(
        wire_decode::<QueryRecord>(&[0xc4, 0x02, 0x01, 0x02]).unwrap(),
        value
    );
    // Named mode produces the same bin bytes.
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, [0xc4, 0x02, 0x01, 0x02]);
    // The named decoder routes the bin marker to IdBytes via
    // visit_bytes/visit_byte_buf (query_record.rs:87-93).
    assert_eq!(rmp_serde::from_slice::<QueryRecord>(&named).unwrap(), value);
    // Non-vacuous: IdBytes is a distinct variant from Direct(Bin), whose
    // encoder emits the identical bin8 bytes.
    assert_ne!(value, QueryRecord::Direct(QueryValue::Bin(vec![1, 2])));
}

#[test]
fn query_record_inserted_without_id_passes_through_the_field_map() {
    // InsertedRecord{id: None, fields: Map} serializes only the sorted field
    // pairs (ops/write/inserted_record.rs:47-88), and its Deserialize decodes
    // a QueryValue with id None (inserted_record.rs:90-98), so this
    // round-trips exactly.
    let mut fields = TMap::default();
    fields.insert("b".to_string(), QueryValue::Int(7));
    let value = QueryRecord::Inserted(InsertedRecord {
        id: None,
        fields: QueryValue::Map(fields),
    });
    assert_eq!(wire_encode(&value).unwrap(), [0x81, 0xa1, b'b', 0x07]);
    assert_eq!(
        wire_decode::<QueryRecord>(&[0x81, 0xa1, b'b', 0x07]).unwrap(),
        value
    );
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, [0x81, 0xa1, b'b', 0x07]);
    assert_eq!(rmp_serde::from_slice::<QueryRecord>(&named).unwrap(), value);
}

#[test]
fn query_record_inserted_with_id_injects_sorted_key_and_folds_on_decode() {
    // With id Some, InsertedRecord injects "_id" in sorted-key position
    // (inserted_record.rs:53-70): "_id" < "b", so the frame is
    // {"_id": "<16x'1'>", "b": 7}. RecordId of 16 zero bytes displays as
    // sixteen '1' chars (base58; pinned in tagged/pagination_tests.rs:113).
    let id = RecordId::try_from_bytes(&[0u8; 16]).unwrap();
    let mut fields = TMap::default();
    fields.insert("b".to_string(), QueryValue::Int(7));
    let value = QueryRecord::Inserted(InsertedRecord {
        id: Some(id),
        fields: QueryValue::Map(fields),
    });
    let mut golden = vec![0x82, 0xa3, b'_', b'i', b'd', 0xb0];
    golden.extend_from_slice(&[0x31u8; 16]);
    golden.extend_from_slice(&[0xa1, b'b', 0x07]);
    // 25 bytes; recount: fixmap2 header (1) + "_id" key (4) + bin16 header
    // 0xb0 (1) + sixteen 0x31 payload bytes (16) + "b" key (2) + 0x07 (1)
    // = 25.
    assert_eq!(golden.len(), 25);
    assert_eq!(wire_encode(&value).unwrap(), golden);
    // Decoding loses the typed id: InsertedRecord::deserialize yields
    // id: None with "_id" folded into the fields map
    // (inserted_record.rs:90-98).
    let mut decoded_fields = TMap::default();
    decoded_fields.insert("_id".to_string(), QueryValue::Str("1".repeat(16)));
    decoded_fields.insert("b".to_string(), QueryValue::Int(7));
    let decoded = QueryRecord::Inserted(InsertedRecord {
        id: None,
        fields: QueryValue::Map(decoded_fields),
    });
    assert_eq!(wire_decode::<QueryRecord>(&golden).unwrap(), decoded);
}

#[test]
fn query_record_rejects_non_finite_float_and_trailing_bytes() {
    // visit_f64 rejects non-finite floats (query_record.rs:117-121);
    // quiet NaN = 0x7ff8000000000000.
    let nan = [0xcb, 0x7f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    let error = wire_decode::<QueryRecord>(&nan).expect_err("NaN decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{nan:02x?}: {error:?}, expected Decode"
    );
    // Two concatenated values are refused by the trailing-bytes check
    // (wire/codec/entry.rs:46-51).
    let error = wire_decode::<QueryRecord>(&[0x07, 0x07]).expect_err("trailing bytes decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "trailing bytes: {error:?}, expected Decode"
    );
}

// Note: QueryRecord has no unknown-member or positional reject case — its
// hand-written `deserialize_any` visitor (query_record.rs:155-159) accepts
// arrays as Direct(List) and has no member ids to deny. ReadQuery's deny /
// positional rejects are pinned in
// read_side/filter/read_query_tests.rs instead.

// Derive anchors: QueryRecord passthrough Serialize is
// read/core/query_record.rs:58-68; the bin -> IdBytes / value -> Direct
// visitor is query_record.rs:78-153; Deserialize's deserialize_any entry is
// query_record.rs:155-159; the non-finite float reject is
// query_record.rs:117-121; InsertedRecord's sorted-_id serialize and
// id-None deserialize are ops/write/inserted_record.rs:47-98.
