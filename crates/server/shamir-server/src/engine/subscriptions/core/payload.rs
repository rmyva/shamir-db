use serde::{Deserialize, Serialize};
use shamir_db::engine::table::InternerReadView;
use shamir_db::types::value::QueryValue;
use shamir_query_types::read::FieldId;
use shamir_query_types::subscription_wire::{
    encode_subscription_data, ReactiveError, SubscriptionData, SubscriptionDataOp,
    SubscriptionKeyRecord, SubscriptionRecord, SubscriptionWireError,
};
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};
use shamir_query_types::write::DVal;
use shamir_tx::ChangeOp;

pub fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(s, "{b:02x}").expect("write to String is infallible");
    }
    s
}

fn key_value_from_storage_bytes(bytes: &[u8]) -> QueryValue {
    // Master-parity decode: a key whose bytes are exactly ONE MessagePack
    // value keeps its decoded form (string table keys stay strings — the
    // named payload parity oracle pins this). Anything else falls back to
    // the stable hex form of the raw bytes: raw binary record ids must not
    // truncate to their first byte's value the way an unguarded
    // `from_slice` would (it ignores trailing bytes).
    let mut deserializer = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    if let Ok(value) = QueryValue::deserialize(&mut deserializer) {
        if deserializer.position() == bytes.len() as u64 {
            return value;
        }
    }
    QueryValue::Str(hex_encode(bytes))
}

fn data_op(op: &ChangeOp) -> SubscriptionDataOp {
    match op {
        ChangeOp::Put => SubscriptionDataOp::Put,
        ChangeOp::Delete => SubscriptionDataOp::Delete,
    }
}

/// Best-effort `QueryValue` -> `DVal` conversion for subscription push
/// payloads (report 451 §2: `key`/`value` are literal `DVal`s of the event's
/// source repo, with `DVal` maps keyed by canonical `FieldId`s).
///
/// Map members whose key cannot be resolved to a `FieldId` through the
/// interner are OMITTED (a `DVal::Map` cannot carry a plain string key),
/// mirroring the receipt-side conversion in
/// `shamir-engine`'s `dval_from_query_value`. `Dec` has no exact `DVal`
/// carrier and rides as its decimal string; `Big` maps to `DVal::Int` /
/// `DVal::Uint` when it fits, else its decimal string.
pub(crate) fn dval_from_query_value(
    value: &QueryValue,
    interner: Option<&InternerReadView>,
) -> DVal {
    match value {
        QueryValue::Null => DVal::Null,
        QueryValue::Bool(v) => DVal::Bool(*v),
        QueryValue::Int(v) => DVal::Int(*v),
        QueryValue::F64(v) => DVal::Float(*v),
        QueryValue::Dec(v) => DVal::String(v.to_string()),
        QueryValue::Big(v) => {
            // A `Big` inside the signed range is `DVal::Int`; above `i64::MAX`
            // (and within `u64`) it is the canonical `DVal::Uint`; anything
            // wider rides as its decimal string.
            if let Ok(int) = i64::try_from(v) {
                DVal::Int(int)
            } else if let Ok(uint) = u64::try_from(v) {
                DVal::Uint(uint)
            } else {
                DVal::String(v.to_string())
            }
        }
        QueryValue::Str(v) => DVal::String(v.clone()),
        QueryValue::Bin(v) => DVal::Binary(v.clone()),
        QueryValue::List(items) => DVal::Array(
            items
                .iter()
                .map(|v| dval_from_query_value(v, interner))
                .collect(),
        ),
        QueryValue::Set(items) => DVal::Array(
            items
                .iter()
                .map(|v| dval_from_query_value(v, interner))
                .collect(),
        ),
        QueryValue::Map(map) => {
            let mut out = shamir_collections::TMap::default();
            for (key, item) in map {
                let Some(id) = interner.and_then(|interner| interner.get_ind(key)) else {
                    continue;
                };
                let Some(field) = FieldId::new(id.id()) else {
                    continue;
                };
                out.insert(field, dval_from_query_value(item, interner));
            }
            DVal::Map(out)
        }
    }
}

fn named_encode<T: Serialize>(
    payload: &T,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    encode_reply(payload, codec).map_err(|error| SubscriptionWireError::Encode(error.to_string()))
}

fn named_str(op: &ChangeOp) -> &'static str {
    match op {
        ChangeOp::Put => "put",
        ChangeOp::Delete => "delete",
    }
}

#[derive(Serialize)]
struct EventData<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a QueryValue>,
    commit_version: u64,
}

/// Encode one live/replayed record change. Under the numeric inner profile
/// the payload is the tagged `SubscriptionData::Records` root; the named
/// format is byte-identical to the historical `EventData` map. An encode
/// failure is returned as `Err` — never silently as empty success bytes.
pub fn make_event_data(
    change: &shamir_tx::changefeed::RecordChange,
    value_qv: Option<&QueryValue>,
    interner: Option<&InternerReadView>,
    commit_version: u64,
    source_ordinal: u64,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let key_value = key_value_from_storage_bytes(&change.key);
    if matches!(codec, BodyCodec::Numeric) {
        // `QueryValue` IS `shamir_types::Value<String>`: the wire record's
        // literal key/value borrow the decoded forms directly. Absent vs
        // present-nil value follows `value_qv` exactly (a present nil user
        // value must survive as member id 3 = nil, not as an omitted id).
        let record = SubscriptionRecord {
            table: change.table.clone(),
            op: data_op(&change.op),
            key: dval_from_query_value(&key_value, interner),
            value: value_qv.map(|value| dval_from_query_value(value, interner)),
            commit_version,
            source_ordinal,
        };
        encode_subscription_data(&SubscriptionData::Records(record))
    } else {
        let payload = EventData {
            table: &change.table,
            op: named_str(&change.op),
            key: &key_value,
            value: value_qv,
            commit_version,
        };
        named_encode(&payload, codec)
    }
}

#[derive(Serialize)]
struct KeysData<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    commit_version: u64,
}

/// Encode one live/replayed key-only change (`SubscriptionData::Keys` under
/// the numeric inner profile; the historical `KeysData` map named).
pub fn make_keys_data(
    table: &str,
    op: &ChangeOp,
    key: &[u8],
    commit_version: u64,
    source_ordinal: u64,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let key_value = key_value_from_storage_bytes(key);
    if matches!(codec, BodyCodec::Numeric) {
        let record = SubscriptionKeyRecord {
            table: table.to_owned(),
            op: data_op(op),
            key: dval_from_query_value(&key_value, None),
            commit_version,
            source_ordinal,
        };
        encode_subscription_data(&SubscriptionData::Keys(record))
    } else {
        let payload = KeysData {
            table,
            op: named_str(op),
            key: &key_value,
            commit_version,
        };
        named_encode(&payload, codec)
    }
}

#[derive(Serialize)]
struct SnapshotEvent<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    value: &'a QueryValue,
    commit_version: u64,
}

/// Snapshot Records payload: `op = put`, wire `commit_version` 0, the row's
/// `_id` (or nil) as the key and the full record as a PRESENT value member.
pub fn make_snapshot_data(
    table: &str,
    key: &QueryValue,
    value: &QueryValue,
    interner: Option<&InternerReadView>,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    if matches!(codec, BodyCodec::Numeric) {
        let record = SubscriptionRecord {
            table: table.to_owned(),
            op: SubscriptionDataOp::Put,
            key: dval_from_query_value(key, interner),
            value: Some(dval_from_query_value(value, interner)),
            commit_version: 0,
            source_ordinal: 0,
        };
        encode_subscription_data(&SubscriptionData::Records(record))
    } else {
        let payload = SnapshotEvent {
            table,
            op: "put",
            key,
            value,
            commit_version: 0,
        };
        named_encode(&payload, codec)
    }
}

#[derive(Serialize)]
struct SnapshotKeys<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    commit_version: u64,
}

/// Snapshot Keys payload: the same declared field order as the live Keys
/// payload (`table, op, key, commit_version` — no value member) so a
/// numeric subscriber decodes snapshot frames identically.
pub fn make_snapshot_keys_data(
    table: &str,
    key: &QueryValue,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    if matches!(codec, BodyCodec::Numeric) {
        let record = SubscriptionKeyRecord {
            table: table.to_owned(),
            op: SubscriptionDataOp::Put,
            key: dval_from_query_value(key, None),
            commit_version: 0,
            source_ordinal: 0,
        };
        encode_subscription_data(&SubscriptionData::Keys(record))
    } else {
        let payload = SnapshotKeys {
            table,
            op: "put",
            key,
            commit_version: 0,
        };
        named_encode(&payload, codec)
    }
}

/// Reactive Batch/Call failure payload: `{error: …}` named, the tagged
/// `SubscriptionData::ReactiveError` root numeric.
pub fn make_reactive_error_data(
    error: &str,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    if matches!(codec, BodyCodec::Numeric) {
        // The numeric payload carries only the numeric fault tag (report
        // 451 §2: `{3: {0: WireFault}}`) — the human-readable message stays
        // on the named format and the server log.
        encode_subscription_data(&SubscriptionData::ReactiveError(ReactiveError {
            error: shamir_query_types::wire::WireFault::code(
                shamir_query_types::wire::WireFaultCode::Internal,
            ),
        }))
    } else {
        let mut m = shamir_collections::TMap::default();
        m.insert("error".to_owned(), QueryValue::Str(error.to_owned()));
        named_encode(&QueryValue::Map(m), codec)
    }
}
