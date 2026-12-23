//! Id-keyed values to name-keyed [`QueryValue`]s: `DVal` trees and the
//! id-keyed storage bytes of a record.

use std::cell::Cell;
use std::collections::BTreeSet;

use serde::Deserialize;
use shamir_collections::TMap;
use shamir_query_types::read::{admin_reply_members, FieldId, QueryRecord, JOURNAL_HOLD_MEMBERS};
use shamir_query_types::write::DVal;
use shamir_types::codecs::interned::record_view_deintern_with;
use shamir_types::record_view::{RecordValue, RecordView};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::error::ClientError;
#[cfg(test)]
use crate::interner_cache::FieldMap;

/// `(scope slot, field id)` -> spelling; `None` slot = the producing repo.
pub(super) type Lookup<'a> = dyn Fn(Option<u64>, u64) -> Option<String> + 'a;

/// An id-keyed map with its keys spelled, or the first id `lookup` misses.
pub(super) fn dval_map(
    fields: &TMap<FieldId, DVal>,
    lookup: &Lookup<'_>,
) -> Result<TMap<String, QueryValue>, u64> {
    let mut map = shamir_collections::new_map();
    for (id, value) in fields {
        let key = lookup(None, id.get()).ok_or(id.get())?;
        map.insert(key, dval_to_value(value, lookup)?);
    }
    Ok(map)
}

/// Convert a `DVal` operand tree into its `QueryValue` view. A reflective key
/// becomes its spelling; an executable node carries no literal and is `Null`.
pub(super) fn dval_to_value(dval: &DVal, lookup: &Lookup<'_>) -> Result<QueryValue, u64> {
    Ok(match dval {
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
                .map(|item| dval_to_value(item, lookup))
                .collect::<Result<Vec<QueryValue>, u64>>()?,
        ),
        DVal::Map(fields) => QueryValue::Map(dval_map(fields, lookup)?),
        DVal::ReflectiveKey { scope, field } => {
            QueryValue::Str(lookup(Some(*scope), field.get()).ok_or(field.get())?)
        }
        DVal::Executable(_) => QueryValue::Null,
    })
}

/// Give the values of a positional admin reply their member names.
pub(super) fn name_admin(key: &str, records: &mut [QueryRecord]) -> Result<(), ClientError> {
    let unnamed =
        || ClientError::Protocol(format!("admin reply of {key:?} has an unexpected shape"));
    let plain = |value: &DVal| dval_to_value(value, &|_, _| None).map_err(|_| unnamed());
    let named = |members: &[&str], values: &[QueryValue]| {
        let mut map = shamir_collections::new_map();
        for (member, value) in members.iter().zip(values) {
            map.insert((*member).to_owned(), value.clone());
        }
        QueryValue::Map(map)
    };
    for record in records {
        let QueryRecord::Result(DVal::Array(values), _) = record else {
            continue;
        };
        let members = admin_reply_members(key, values.len()).ok_or_else(unnamed)?;
        let mut values = values.iter().map(plain).collect::<Result<Vec<_>, _>>()?;
        if key == "list_journal_holds" {
            for (member, value) in members.iter().zip(&mut values) {
                let (&"journal_holds", QueryValue::List(rows)) = (member, value) else {
                    continue;
                };
                for row in rows {
                    let QueryValue::List(cells) = row else {
                        return Err(unnamed());
                    };
                    if cells.len() != JOURNAL_HOLD_MEMBERS.len() {
                        return Err(unnamed());
                    }
                    *row = named(JOURNAL_HOLD_MEMBERS, cells);
                }
            }
        }
        *record = QueryRecord::Direct(named(members, &values));
    }
    Ok(())
}

/// Outcome of de-interning one id-keyed record.
pub(super) enum RowDeintern {
    Resolved(QueryValue),
    /// A field id is not in the dictionary.
    Missing,
}

/// De-intern one id-keyed record, reporting an unknown field id instead of
/// failing so the caller can refresh the dictionary once and retry.
pub(super) fn deintern_id_bytes_row(
    bytes: &[u8],
    name_of: &dyn Fn(u64) -> Option<String>,
) -> Result<RowDeintern, ClientError> {
    let view = validated_row_view(bytes)?;
    let missing = Cell::new(false);
    let resolver = |id: u64| match name_of(id) {
        Some(name) => Some(name),
        None => {
            missing.set(true);
            None
        }
    };
    match record_view_deintern_with(&view, &resolver) {
        Ok(value) => Ok(RowDeintern::Resolved(value)),
        Err(_) if missing.get() => Ok(RowDeintern::Missing),
        Err(_) => Err(ClientError::Protocol(
            "de-intern: id-keyed row could not be resolved".into(),
        )),
    }
}

fn validated_row_view(bytes: &[u8]) -> Result<RecordView<'_>, ClientError> {
    let invalid = || ClientError::Protocol("de-intern: malformed id-keyed row".into());
    let mut decoder = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    decoder.set_max_depth(128);
    InnerValue::deserialize(&mut decoder).map_err(|_| invalid())?;
    if decoder.get_ref().position() != bytes.len() as u64 {
        return Err(invalid());
    }
    let view = RecordView::new(bytes).map_err(|_| invalid())?;
    if !complete_map(&view) {
        return Err(invalid());
    }
    Ok(view)
}

fn complete_map(view: &RecordView<'_>) -> bool {
    let mut ids = BTreeSet::new();
    for (key, value) in view.fields() {
        if !ids.insert(key.id()) || !complete_value(&value) {
            return false;
        }
    }
    ids.len() == view.len()
}

fn complete_value(value: &RecordValue<'_>) -> bool {
    match value {
        RecordValue::Map(view) => complete_map(view),
        RecordValue::Arr(seq) => {
            let mut count = 0;
            for value in seq.iter() {
                if !complete_value(&value) {
                    return false;
                }
                count += 1;
            }
            count == seq.len()
        }
        _ => true,
    }
}

#[cfg(test)]
pub(crate) fn try_deintern_map(
    bytes: &[u8],
    field_map: &FieldMap,
) -> Result<Option<QueryValue>, ClientError> {
    match deintern_id_bytes_row(bytes, &|id| field_map.name_of(id))? {
        RowDeintern::Resolved(value) => Ok(Some(value)),
        RowDeintern::Missing => Ok(None),
    }
}

#[cfg(test)]
pub(crate) fn dval_row_map(
    fields: &TMap<FieldId, DVal>,
    field_map: &FieldMap,
) -> Result<QueryValue, u64> {
    dval_map(fields, &|_, id| field_map.name_of(id)).map(QueryValue::Map)
}
