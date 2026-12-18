use shamir_types::types::value::QueryValue;

/// The textual field names of a record map (FK1: lowered through the repo
/// dictionary before insertion).
pub fn record_field_names(record: &QueryValue) -> Vec<&str> {
    match record {
        QueryValue::Map(entries) => entries.iter().map(|(k, _)| k.as_str()).collect(),
        _ => panic!("insert row payload must be a map"),
    }
}

/// Assert the numeric validation-fault surface (§15): an autocommit
/// validator rejection reaches the client as
/// `Validator rejected: <repo>/[<field ids>]: <code>`. Rule kinds carry no
/// string label on the wire; `code` is the numeric WireFaultCode.
pub fn assert_validator_fault(msg: &str, code: u64) {
    assert!(
        msg.contains("Validator rejected") && msg.contains(&format!("]: {code}")),
        "expected numeric validator fault {code}, got: {msg}"
    );
}

/// Scalar/structural `DVal` → `QueryValue` (row-field comparison in tests).
pub fn dval_scalar_to_qv(dval: &shamir_query_types::write::DVal) -> QueryValue {
    use shamir_query_types::write::DVal;
    match dval {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        DVal::Uint(v) => QueryValue::from(*v),
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Array(items) => QueryValue::List(items.iter().map(dval_scalar_to_qv).collect()),
        DVal::Map(_) | DVal::Executable(_) | DVal::ReflectiveKey { .. } => QueryValue::Null,
    }
}

/// Read one id-keyed field out of a numeric read row (`Full`, tag 22:
/// `DVal::Map` keyed by field id). Panics on any other row shape so a
/// producer regression surfaces instead of silently reading nothing.
pub fn row_field(
    rec: &shamir_query_types::read::QueryRecord,
    id: shamir_query_types::read::FieldId,
) -> Option<QueryValue> {
    match rec {
        shamir_query_types::read::QueryRecord::Full(
            shamir_query_types::write::DVal::Map(map),
            _,
        ) => map.get(&id).map(dval_scalar_to_qv),
        other => panic!("expected a numeric Full row, got: {other:?}"),
    }
}
