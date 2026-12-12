use serde::{Deserialize, Serialize};
use shamir_db::types::value::QueryValue;
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};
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

#[derive(Serialize)]
struct EventData<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a QueryValue>,
    commit_version: u64,
}

pub fn make_event_data(
    change: &shamir_tx::changefeed::RecordChange,
    value_qv: Option<&QueryValue>,
    commit_version: u64,
    codec: BodyCodec,
) -> Vec<u8> {
    let op_str = match change.op {
        ChangeOp::Put => "put",
        ChangeOp::Delete => "delete",
    };
    let key_value = key_value_from_storage_bytes(&change.key);

    let payload = EventData {
        table: &change.table,
        op: op_str,
        key: &key_value,
        value: value_qv,
        commit_version,
    };
    encode_reply(&payload, codec).unwrap_or_default()
}

#[derive(Serialize)]
struct KeysData<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    commit_version: u64,
}

pub fn make_keys_data(
    table: &str,
    op: &ChangeOp,
    key: &[u8],
    commit_version: u64,
    codec: BodyCodec,
) -> Vec<u8> {
    let op_str = match op {
        ChangeOp::Put => "put",
        ChangeOp::Delete => "delete",
    };
    let key_value = key_value_from_storage_bytes(key);

    let payload = KeysData {
        table,
        op: op_str,
        key: &key_value,
        commit_version,
    };
    encode_reply(&payload, codec).unwrap_or_default()
}
