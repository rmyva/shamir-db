//! In-process named view of numeric result rows (FKD1 lane 1, extension
//! 5): turns id-keyed `Full` / slot-keyed `Projection` [`QueryRecord`]
//! rows into name-keyed `QueryValue` maps through the reverse dictionary,
//! so tests and in-process callers read rows by spelling again. Unknown
//! ID → [`DictError::UnknownFieldId`]; never a guess.

use shamir_collections::{new_map, TMap};
use shamir_query_types::read::{FieldId, OutputSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

use crate::write::dict::FieldNames;
use crate::write::DictError;

/// Caller-supplied output-slot labels (aliases or default labels derived
/// per FK1 §A.6) for `Projection` rows.
pub type SlotLabels = TMap<OutputSlot, String>;

/// Convert one result row to a name-keyed map.
///
/// - `Full(DVal::Map)` — keys are resolved through the reverse dictionary.
/// - `Projection` — each slot value is kept; the label comes from
///   `slot_labels` (slot keys are ordinals, not dictionary IDs).
/// - `Direct` — already name-keyed; passes through unchanged.
///
/// Every other row shape is a typed [`DictError::NotNamedValue`]; a
/// non-map `Full`/`Result` row has no map form — use [`named_scalar_row`].
pub fn named_row(
    record: &QueryRecord,
    names: &FieldNames,
    slot_labels: &SlotLabels,
) -> Result<TMap<String, QueryValue>, DictError> {
    match record {
        QueryRecord::Full(DVal::Map(values), _) => named_dval_map(values, names),
        QueryRecord::Projection(slots, _) => {
            let mut out = new_map();
            for (slot, value) in slots {
                let label = slot_labels
                    .get(slot)
                    .ok_or(DictError::UnknownOutputSlot(slot.0))?;
                out.insert(label.clone(), named_dval(value, names)?);
            }
            Ok(out)
        }
        QueryRecord::Direct(value) => {
            // Name-keyed Direct rows pass through unchanged (generic read
            // path rows keep their named representation).
            match value {
                QueryValue::Map(map) => Ok(map.clone()),
                _ => Err(DictError::NotNamedValue("Direct(non-map)")),
            }
        }
        _ => {
            let kind = match record {
                QueryRecord::Inserted(_) => "Inserted",
                QueryRecord::IdBytes(_) => "IdBytes",
                QueryRecord::TypedReply(_) => "TypedReply",
                QueryRecord::Result(_, _) => "Result",
                _ => "Full(non-map)",
            };
            Err(DictError::NotNamedValue(kind))
        }
    }
}

/// Convert a non-map `Full`/`Result` row to a plain [`QueryValue`].
pub fn named_scalar_row(record: &QueryRecord, names: &FieldNames) -> Result<QueryValue, DictError> {
    match record {
        QueryRecord::Full(value, _) | QueryRecord::Result(value, _) => named_dval(value, names),
        QueryRecord::Direct(value) => Ok(value.clone()),
        _ => Err(DictError::NotNamedValue("row")),
    }
}

fn named_dval_map(
    values: &TMap<FieldId, DVal>,
    names: &FieldNames,
) -> Result<TMap<String, QueryValue>, DictError> {
    let mut out = new_map();
    for (id, value) in values {
        let name = names.name(*id).ok_or(DictError::UnknownFieldId(id.get()))?;
        out.insert(name.to_owned(), named_dval(value, names)?);
    }
    Ok(out)
}

fn named_dval(value: &DVal, names: &FieldNames) -> Result<QueryValue, DictError> {
    Ok(match value {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        DVal::Uint(v) => QueryValue::from(*v),
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::Binary(bytes) => QueryValue::Bin(bytes.clone()),
        DVal::String(text) => QueryValue::Str(text.clone()),
        DVal::Array(items) => QueryValue::List(
            items
                .iter()
                .map(|item| named_dval(item, names))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        DVal::Map(values) => QueryValue::Map(named_dval_map(values, names)?),
        DVal::Executable(_) => return Err(DictError::NotNamedValue("Executable")),
        DVal::ReflectiveKey { .. } => return Err(DictError::NotNamedValue("ReflectiveKey")),
    })
}
