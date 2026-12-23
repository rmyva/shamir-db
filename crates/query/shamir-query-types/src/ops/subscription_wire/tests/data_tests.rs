//! Frozen byte oracles for the inner `SubscriptionData` bin union.
//!
//! Literals from report 451 §2 rows "Live Records / omitted value /
//! Keys Delete", "Snapshot Records / Keys", "Reactive success /
//! failure" and the two-layer Event row, plus §1's `c1` raw-key note.

use shamir_collections::TMap;

use crate::ops::write::DVal;
use crate::read::FieldId;

use crate::ops::subscription_wire::{
    decode_subscription_data, encode_subscription_data, ReactiveError, SubscriptionData,
    SubscriptionDataOp, SubscriptionKeyRecord, SubscriptionRecord, SubscriptionWireError, KEYS_TAG,
    REACTIVE_ERROR_TAG, REACTIVE_SUCCESS_TAG, RECORDS_TAG,
};

/// §2 row "Live Records": users put k=42 v7.
const RECORDS_HEX: &str = "81008600a57573657273010002a16b032a04070500";
/// §2 row "omitted value": put v3 with no value member (id 3 absent).
const RECORDS_NO_VALUE_HEX: &str = "81008500a57573657273010002a16b04030500";
/// §2 present nil: id 3 present with `c0`, map stays len 6.
const RECORDS_PRESENT_NIL_HEX: &str = "81008600a57573657273010002a16b03c004070500";
/// §2 row "Keys Delete" v9: five-field map, op tag 1, no value id.
const KEYS_DELETE_HEX: &str = "81018500a57573657273010102a16b03090400";
/// §2 snapshot Records: value map {BIN key 1 ("_id"): "k"}, version 0.
const SNAPSHOT_RECORDS_HEX: &str = "81008600a57573657273010002a16b0381c40101a16b04000500";
/// §2 snapshot Keys: five-field map with version 0.
const SNAPSHOT_KEYS_HEX: &str = "81018500a57573657273010002a16b03000400";
/// §2 reactive success: bare BatchResponse `{0:7, 1:{}, 2:[], 4:5}`.
const REACTIVE_SUCCESS_HEX: &str = "8102840007018002900405";
/// §2 reactive failure: `{3: {0: WireFault(Internal)}}` carries numeric fault only.
const REACTIVE_ERROR_HEX: &str = "8103810081000a";
/// §1: a raw key `[c1]` rides as the hex TEXT `c1` (`a26331`).
const HEX_KEY_FRAGMENT_HEX: &str = "a26331";
/// §2 two-layer Event prefix: outer Event whose `data` bin claims the
/// 21-byte `RECORDS_HEX` vector.
const TWO_LAYER_EVENT_PREFIX_HEX: &str = "8400000101020203c415";
/// §2 populated reactive parity: the 33-byte numeric body of
/// `BATCH_RESPONSE_NUMERIC` (`response_tests.rs`, transcribed manually),
/// prefixed by the two-byte union root `81 02`. The ambient
/// `interner_delta` member (BatchResponse.6) is tombstoned by design §B
/// and never appears on the wire, so the populated body is the six-field
/// `86` frame, not the old 48-byte seven-field one.
const BATCH_RESPONSE_NUMERIC_LEN: usize = 33;
/// The populated `BatchResponse` numeric body: `86` six-field
/// map — `00 07` id, `01 {0: {1: []}}` results (slot 0, default record),
/// `02 90` plan, `03 {1: {0: 1}}` edge provenance, `04 05` time,
/// `05` TransactionInfo with numeric status 0; member 6 is a tombstone.
const REACTIVE_SUCCESS_BODY_HEX: &str =
    "860007018100810190029003810181000104050586000101000529062a07c30800";

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// Tag constants match the report allocation (0 Records, 1 Keys,
/// 2 ReactiveSuccess, 3 ReactiveError).
#[test]
fn union_tags_match_the_allocation() {
    assert_eq!(RECORDS_TAG, 0);
    assert_eq!(KEYS_TAG, 1);
    assert_eq!(REACTIVE_SUCCESS_TAG, 2);
    assert_eq!(REACTIVE_ERROR_TAG, 3);
}

/// §2 row "Live Records" decodes field by field.
#[test]
fn live_records_decode() {
    let data = decode_subscription_data(&hex(RECORDS_HEX)).expect("records");
    let SubscriptionData::Records(record) = &data else {
        panic!("expected variant 0");
    };
    assert_eq!(record.table, "users");
    assert_eq!(record.op, SubscriptionDataOp::Put);
    assert_eq!(record.key, DVal::String("k".to_owned()));
    assert_eq!(record.value, Some(DVal::Int(42)));
    assert_eq!(record.commit_version, 7);
    assert_eq!(record.source_ordinal, 0);
    assert_eq!(
        encode_subscription_data(&data).expect("re-encode"),
        hex(RECORDS_HEX)
    );
}

/// §2 row "omitted value": id 3 is ABSENT (None), map length 4.
#[test]
fn absent_value_stays_absent() {
    let data = decode_subscription_data(&hex(RECORDS_NO_VALUE_HEX)).expect("records");
    let SubscriptionData::Records(record) = &data else {
        panic!("expected variant 0");
    };
    assert_eq!(record.value, None);
    assert_eq!(
        encode_subscription_data(&data).expect("re-encode"),
        hex(RECORDS_NO_VALUE_HEX)
    );
}

/// §2 present nil: id 3 present with `c0` decodes to `DVal::Null`,
/// distinct from the absent member, and the map stays length 5.
#[test]
fn present_nil_is_preserved_as_null() {
    let data = decode_subscription_data(&hex(RECORDS_PRESENT_NIL_HEX)).expect("records");
    let SubscriptionData::Records(record) = &data else {
        panic!("expected variant 0");
    };
    assert_eq!(record.value, Some(DVal::Null));
    assert_eq!(
        encode_subscription_data(&data).expect("re-encode"),
        hex(RECORDS_PRESENT_NIL_HEX)
    );
    let absent = decode_subscription_data(&hex(RECORDS_NO_VALUE_HEX)).expect("records");
    assert_ne!(absent, data);
}

/// §2 row "Keys Delete": op tag 1, four fields, no value member.
#[test]
fn keys_delete_decode() {
    let data = decode_subscription_data(&hex(KEYS_DELETE_HEX)).expect("keys");
    let SubscriptionData::Keys(record) = &data else {
        panic!("expected variant 1");
    };
    assert_eq!(record.table, "users");
    assert_eq!(record.op, SubscriptionDataOp::Delete);
    assert_eq!(record.key, DVal::String("k".to_owned()));
    assert_eq!(record.commit_version, 9);
    assert_eq!(record.source_ordinal, 0);
    assert_eq!(
        encode_subscription_data(&data).expect("re-encode"),
        hex(KEYS_DELETE_HEX)
    );
}

/// §2 snapshot rows: variants 0/1 with a `{"_id": "k"}` document-map value
/// (`DVal::Map` keyed by canonical `FieldId` 1, BIN wire key `c4 01 01`) and
/// commit_version 0.
#[test]
fn snapshot_shapes_decode_with_version_zero() {
    let data = decode_subscription_data(&hex(SNAPSHOT_RECORDS_HEX)).expect("snapshot records");
    let SubscriptionData::Records(record) = &data else {
        panic!("expected variant 0");
    };
    // DVal document maps are keyed by canonical `FieldId`s (BIN wire
    // keys); the snapshot row carries the `_id` field (id 1) as "k".
    let mut id_row = TMap::default();
    id_row.insert(FieldId::new(1).unwrap(), DVal::String("k".to_owned()));
    assert_eq!(record.value, Some(DVal::Map(id_row)));
    assert_eq!(record.commit_version, 0);
    assert_eq!(
        encode_subscription_data(&data).expect("re-encode"),
        hex(SNAPSHOT_RECORDS_HEX)
    );
    let data = decode_subscription_data(&hex(SNAPSHOT_KEYS_HEX)).expect("snapshot keys");
    let SubscriptionData::Keys(record) = &data else {
        panic!("expected variant 1");
    };
    assert_eq!(record.commit_version, 0);
    assert_eq!(
        encode_subscription_data(&data).expect("re-encode"),
        hex(SNAPSHOT_KEYS_HEX)
    );
}

/// §2 reactive success: a bare `BatchResponse` (no DB root) with the
/// minimal holes-only body, re-encoded byte-exact.
#[test]
fn reactive_success_decodes_and_encodes_bare() {
    let data = decode_subscription_data(&hex(REACTIVE_SUCCESS_HEX)).expect("reactive success");
    let SubscriptionData::ReactiveSuccess(response) = &data else {
        panic!("expected variant 2");
    };
    assert_eq!(response.id, 7);
    assert!(response.results.is_empty());
    assert!(response.execution_plan.is_empty());
    assert_eq!(response.execution_time_us, 5);
    assert_eq!(
        encode_subscription_data(&data).expect("re-encode"),
        hex(REACTIVE_SUCCESS_HEX)
    );
}

/// §2 reactive failure: `{3: {0: WireFault(Internal)}}` carries numeric fault only.
#[test]
fn reactive_error_decodes() {
    let data = decode_subscription_data(&hex(REACTIVE_ERROR_HEX)).expect("reactive error");
    assert_eq!(
        data,
        SubscriptionData::ReactiveError(ReactiveError {
            error: crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
        })
    );
    assert_eq!(
        encode_subscription_data(&data).expect("re-encode"),
        hex(REACTIVE_ERROR_HEX)
    );
}

/// §2 populated reactive parity: the 33-byte tombstone-free BatchResponse
/// body decodes and re-encodes byte-exact under variant 2 (the exact
/// 33 bytes of `BATCH_RESPONSE_NUMERIC`, not its 37-byte DB wrapper).
#[test]
fn populated_reactive_parity_is_thirty_three_bytes() {
    let mut full = vec![0x81, REACTIVE_SUCCESS_TAG as u8];
    full.extend_from_slice(&hex(REACTIVE_SUCCESS_BODY_HEX));
    assert_eq!(full.len(), 2 + BATCH_RESPONSE_NUMERIC_LEN);
    let data = decode_subscription_data(&full).expect("populated reactive success");
    let SubscriptionData::ReactiveSuccess(response) = &data else {
        panic!("expected variant 2");
    };
    let alias = response
        .results
        .get(&crate::read::OpSlot(0))
        .expect("alias u");
    assert!(alias.records.is_empty());
    assert_eq!(encode_subscription_data(&data).expect("re-encode"), full);
}

/// Field-id-wire ruling 18 order (walk before typed decode): a Records
/// payload whose value member nests 257 singleton arrays over the scalar
/// `0` is refused by the raw depth walker (`MAX_RAW_WIRE_DEPTH = 256`,
/// deepest container level 259) before the typed recursive `Value`
/// decode ever runs. Bytes are derived structurally from
/// `{0:{0:table,1:op,2:key,3:value,4:commit_version,5:source_ordinal}}`
/// with table `t`, Put, key `k`, commit 1, ordinal 1. Length ledger:
/// prefix `81 00 86 00 a1 74 01 00 02 a1 6b 03` = 12 bytes,
/// value = 1 scalar + 257 × 1 array marker = 258 bytes, suffix
/// `04 01 05 01` = 4 bytes, total 274.
#[test]
fn depth_over_256_is_refused_before_typed_decode() {
    let mut value = vec![0x00u8]; // innermost scalar
    for _ in 0..257 {
        let mut next = vec![0x91]; // one more singleton array
        next.append(&mut value);
        value = next;
    }
    let mut bytes = vec![0x81, 0x00, 0x86, 0x00]; // union root, record map, id 0
    bytes.extend_from_slice(&[0xa1, 0x74]); // fixstr "t"
    bytes.extend_from_slice(&[0x01, 0x00, 0x02]); // op Put, id 2
    bytes.extend_from_slice(&[0xa1, 0x6b]); // fixstr "k"
    bytes.push(0x03); // id 3: the deeply nested value
    bytes.append(&mut value);
    bytes.extend_from_slice(&[0x04, 0x01, 0x05, 0x01]); // commit 1, ordinal 1
    assert_eq!(bytes.len(), 274);
    let error =
        decode_subscription_data(&bytes).expect_err("nesting beyond the raw wire depth bound");
    assert!(
        matches!(
            &error,
            SubscriptionWireError::Decode(message)
                if message.contains("nesting exceeds the depth bound")
        ),
        "expected the raw depth-walker refusal, got {error}"
    );
}

/// §2 two-layer Event: the bin payload is the complete 21-byte
/// `SubscriptionData` root (not the 19-byte bare record map); the outer
/// `data` bin header sits at bytes 8..10 and the payload follows it.
#[test]
fn two_layer_event_bin_is_the_full_union_root() {
    let mut bin = hex(RECORDS_HEX);
    assert_eq!(bin.len(), 21);
    let mut frame = hex(TWO_LAYER_EVENT_PREFIX_HEX);
    frame.append(&mut bin);
    assert_eq!(
        &frame[8..10],
        &[0xc4, 0x15],
        "bin header at bytes 8..10: frame = {:02x?}",
        frame
    );
    let data = decode_subscription_data(&frame[10..]).expect("bin payload");
    assert!(
        matches!(data, SubscriptionData::Records(_)),
        "expected variant 0 in payload {:02x?}",
        &frame[10..]
    );
}

/// §1 raw-key note: the storage key `[c1]` rides as the hex TEXT `c1`
/// (`a26331`), never as a bin or a truncated number.
#[test]
fn raw_key_rides_as_hex_text() {
    let record = SubscriptionRecord {
        table: "users".to_owned(),
        op: SubscriptionDataOp::Put,
        key: DVal::String("c1".to_owned()),
        value: Some(DVal::Int(2)),
        commit_version: 3,
        source_ordinal: 0,
        incarnation: None,
    };
    let bytes = encode_subscription_data(&SubscriptionData::Records(record)).expect("encode");
    let needle = hex(HEX_KEY_FRAGMENT_HEX);
    assert!(
        bytes.windows(needle.len()).any(|w| w == needle),
        "expected the hex-text key fragment a26331"
    );
}

/// The incarnation rides as its own member only when present, and both
/// change shapes read it back.
#[test]
fn the_table_incarnation_rides_only_when_present() {
    let record = SubscriptionRecord {
        table: "users".to_owned(),
        op: SubscriptionDataOp::Put,
        key: DVal::String("k".to_owned()),
        value: None,
        commit_version: 3,
        source_ordinal: 0,
        incarnation: None,
    };
    let keys = SubscriptionKeyRecord {
        table: "users".to_owned(),
        op: SubscriptionDataOp::Delete,
        key: DVal::String("k".to_owned()),
        commit_version: 3,
        source_ordinal: 0,
        incarnation: None,
    };
    let without = [
        SubscriptionData::Records(record.clone()),
        SubscriptionData::Keys(keys.clone()),
    ];
    let with = [
        SubscriptionData::Records(SubscriptionRecord {
            incarnation: Some([9; 16]),
            ..record
        }),
        SubscriptionData::Keys(SubscriptionKeyRecord {
            incarnation: Some([9; 16]),
            ..keys
        }),
    ];
    for (bare, named) in without.into_iter().zip(with) {
        let bare_bytes = encode_subscription_data(&bare).expect("encode");
        let named_bytes = encode_subscription_data(&named).expect("encode");
        assert!(named_bytes.len() > bare_bytes.len());
        assert_eq!(decode_subscription_data(&bare_bytes).expect("decode"), bare);
        assert_eq!(
            decode_subscription_data(&named_bytes).expect("decode"),
            named
        );
    }
}
