use serde::Deserialize;
use shamir_db::engine::table::InternerReadView;
use shamir_db::types::value::QueryValue;
use shamir_query_types::read::FieldId;
use shamir_query_types::subscription_wire::{
    encode_subscription_data, ReactiveError, SubscriptionData, SubscriptionDataOp,
    SubscriptionKeyRecord, SubscriptionRecord, SubscriptionWireError,
};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_tx::ChangeOp;

/// Reverse of `dval_from_query_value` for numeric read rows: convert a
/// `FieldId`-keyed row `DVal` into a name-keyed `QueryValue` through the
/// interner's reverse spelling. Members whose field id has no reverse
/// spelling are OMITTED, mirroring the forward conversion (a `DVal::Map`
/// cannot carry a plain string key, and a `QueryValue::Map` cannot carry a
/// numeric one). `Executable` and `ReflectiveKey` operands have no
/// query-value form and collapse to `Null`.
pub(crate) fn dval_row_to_query_value(
    value: &DVal,
    interner: Option<&InternerReadView>,
) -> QueryValue {
    match value {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        DVal::Uint(v) => QueryValue::from(*v),
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Array(items) => QueryValue::List(
            items
                .iter()
                .map(|item| dval_row_to_query_value(item, interner))
                .collect(),
        ),
        DVal::Map(map) => {
            let mut out = shamir_db::types::common::new_map();
            for (field, item) in map {
                let Some(name) = interner.and_then(|interner| {
                    interner
                        .get_str(&shamir_db::core::interner::InternerKey::new(field.get()))
                        .map(|spelling| spelling.to_string())
                }) else {
                    continue;
                };
                out.insert(name, dval_row_to_query_value(item, interner));
            }
            QueryValue::Map(out)
        }
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => QueryValue::Null,
    }
}

fn dval_from_storage_key(bytes: &[u8], interner: Option<&InternerReadView>) -> DVal {
    let mut deserializer = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    if let Ok(value) = QueryValue::deserialize(&mut deserializer) {
        if deserializer.position() == bytes.len() as u64 {
            return dval_from_query_value(&value, interner);
        }
    }
    DVal::Binary(bytes.to_vec())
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

/// Encode one live/replayed record change as a tagged `SubscriptionData::Records` root.
pub fn make_event_data(
    change: &shamir_tx::changefeed::RecordChange,
    value_qv: Option<&QueryValue>,
    interner: Option<&InternerReadView>,
    commit_version: u64,
    source_ordinal: u64,
    incarnation: Option<[u8; 16]>,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let record = SubscriptionRecord {
        table: change.table.clone(),
        op: data_op(&change.op),
        key: dval_from_storage_key(&change.key, interner),
        value: value_qv.map(|value| dval_from_query_value(value, interner)),
        commit_version,
        source_ordinal,
        incarnation,
    };
    encode_subscription_data(&SubscriptionData::Records(record))
}

/// Encode one live/replayed key-only change as `SubscriptionData::Keys`.
pub fn make_keys_data(
    table: &str,
    op: &ChangeOp,
    key: &[u8],
    commit_version: u64,
    source_ordinal: u64,
    incarnation: Option<[u8; 16]>,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let record = SubscriptionKeyRecord {
        table: table.to_owned(),
        op: data_op(op),
        key: dval_from_storage_key(key, None),
        commit_version,
        source_ordinal,
        incarnation,
    };
    encode_subscription_data(&SubscriptionData::Keys(record))
}

/// Snapshot Records payload: `op = put`, wire `commit_version` 0, the row's
/// storage key and full record as a present value member.
pub fn make_snapshot_data(
    table: &str,
    storage_key: &[u8],
    value: &QueryValue,
    interner: Option<&InternerReadView>,
    source_ordinal: u64,
    incarnation: Option<[u8; 16]>,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let record = SubscriptionRecord {
        table: table.to_owned(),
        op: SubscriptionDataOp::Put,
        key: dval_from_storage_key(storage_key, interner),
        value: Some(dval_from_query_value(value, interner)),
        commit_version: 0,
        source_ordinal,
        incarnation,
    };
    encode_subscription_data(&SubscriptionData::Records(record))
}

/// Snapshot Keys payload: numeric `SubscriptionData::Keys` with no value member.
pub fn make_snapshot_keys_data(
    table: &str,
    storage_key: &[u8],
    source_ordinal: u64,
    incarnation: Option<[u8; 16]>,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let record = SubscriptionKeyRecord {
        table: table.to_owned(),
        op: SubscriptionDataOp::Put,
        key: dval_from_storage_key(storage_key, None),
        commit_version: 0,
        source_ordinal,
        incarnation,
    };
    encode_subscription_data(&SubscriptionData::Keys(record))
}

/// Reactive Batch/Call failure payload: the tagged `SubscriptionData::ReactiveError`.
pub fn make_reactive_error_data() -> Result<Vec<u8>, SubscriptionWireError> {
    make_error_data(WireFaultCode::Internal)
}

/// The tagged `SubscriptionData::ReactiveError` with `code`.
pub fn make_error_data(code: WireFaultCode) -> Result<Vec<u8>, SubscriptionWireError> {
    encode_subscription_data(&SubscriptionData::ReactiveError(ReactiveError {
        error: WireFault::code(code),
    }))
}
