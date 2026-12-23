//! Record-map helpers for the numeric field-ID wire (FK1).
//!
//! Split from `scope_util` so binaries that only need the resolver/scope
//! fixture do not carry unused items (each `#[path]` include compiles its
//! own copy and dead code is a hard error under `-D warnings`).

use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::{doc, Doc};
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

fn qv_to_dval(value: &QueryValue, scope: &dyn FieldResolver) -> DVal {
    match value {
        QueryValue::Null => DVal::Null,
        QueryValue::Bool(v) => DVal::Bool(*v),
        QueryValue::Int(v) => DVal::Int(*v),
        QueryValue::F64(v) => DVal::Float(*v),
        QueryValue::Str(v) => DVal::String(v.clone()),
        QueryValue::Bin(v) => DVal::Binary(v.clone()),
        QueryValue::List(items) => {
            DVal::Array(items.iter().map(|v| qv_to_dval(v, scope)).collect())
        }
        QueryValue::Map(entries) => {
            let mut out = shamir_types::types::common::new_map();
            for (key, value) in entries {
                let id = scope
                    .field(key)
                    .unwrap_or_else(|e| panic!("fixture record key {key:?} unresolved: {e}"));
                let id = FieldId::new(id.get()).expect("fixture field id must be nonzero");
                out.insert(id, qv_to_dval(value, scope));
            }
            DVal::Map(out)
        }
        other => panic!("record_doc: unsupported fixture value {other:?}"),
    }
}

/// Lower a record map into a builder [`Doc`] whose literal and nested values
/// resolve through `scope`.
pub fn record_doc(record: &QueryValue, scope: &dyn FieldResolver) -> Doc {
    let mut d = doc();
    if let QueryValue::Map(entries) = record {
        for (k, v) in entries {
            d = d.set_dval(k.clone(), qv_to_dval(v, scope));
        }
    }
    d
}
