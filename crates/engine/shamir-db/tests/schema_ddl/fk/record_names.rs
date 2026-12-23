use shamir_query_types::read::QueryRecord;
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

// Public re-exports: consumers reach the typed receipts through the helper
// module (`crate::record_names::SchemaMutationReceipt`). These come from the
// public `shamir_query_types::read` chain, not a private alias.
pub use shamir_query_types::read::receipts::{
    DescribeTableReceipt, SchemaGetReceipt, SchemaMutationReceipt, SchemaReceiptDto, TypedReplyDto,
};

fn collect_record_field_names<'a>(value: &'a QueryValue, out: &mut Vec<&'a str>) {
    match value {
        QueryValue::Map(entries) => {
            for (key, child) in entries {
                if !out.contains(&key.as_str()) {
                    out.push(key.as_str());
                }
                collect_record_field_names(child, out);
            }
        }
        QueryValue::List(items) => {
            for item in items {
                collect_record_field_names(item, out);
            }
        }
        _ => {}
    }
}

/// The textual field names of a record map (FK1: lowered through the repo
/// dictionary before insertion).
pub fn record_field_names(record: &QueryValue) -> Vec<&str> {
    let mut out = Vec::new();
    collect_record_field_names(record, &mut out);
    out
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
pub fn dval_scalar_to_qv(dval: &DVal) -> QueryValue {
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
pub fn row_field(rec: &QueryRecord, id: shamir_query_types::read::FieldId) -> Option<QueryValue> {
    match rec {
        QueryRecord::Full(DVal::Map(map), _) => map.get(&id).map(dval_scalar_to_qv),
        other => panic!("expected a numeric Full row, got: {other:?}"),
    }
}

// ─── Typed schema / describe receipts ───────────────────────────────────

/// Unwrap a typed `SchemaReceipt::Mutation` reply (set/add/remove schema
/// rule). Panics on any other record shape so a producer regression
/// surfaces instead of silently reading nothing.
pub fn schema_mutation_receipt(rec: &QueryRecord) -> SchemaMutationReceipt {
    match rec {
        QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Mutation { receipt, .. }) => {
                receipt.clone()
            }
            other => panic!("expected a SchemaReceipt::Mutation typed reply, got: {other:?}"),
        },
        other => panic!("expected a typed reply record, got: {other:?}"),
    }
}

/// `ok` member of a schema mutation receipt (double option flattened).
pub fn mutation_ok(receipt: &SchemaMutationReceipt) -> Option<bool> {
    receipt.ok.flatten()
}

/// `removed` member of a schema mutation receipt (double option flattened).
pub fn mutation_removed(receipt: &SchemaMutationReceipt) -> Option<bool> {
    receipt.removed.flatten()
}

/// Unwrap a typed `SchemaReceipt::Get` reply (`GET TABLE SCHEMA`).
pub fn schema_get_receipt(rec: &QueryRecord) -> SchemaGetReceipt {
    match rec {
        QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(receipt)) => receipt.clone(),
            other => panic!("expected a SchemaReceipt::Get typed reply, got: {other:?}"),
        },
        other => panic!("expected a typed reply record, got: {other:?}"),
    }
}

/// Unwrap a typed `DescribeTableReceipt` reply (`DESCRIBE TABLE`).
pub fn describe_table_receipt(rec: &QueryRecord) -> DescribeTableReceipt {
    match rec {
        QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::DescribeTable(receipt) => receipt.clone(),
            other => panic!("expected a DescribeTable typed reply, got: {other:?}"),
        },
        other => panic!("expected a typed reply record, got: {other:?}"),
    }
}
