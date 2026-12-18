//! Typed navigation over batch query references (`RefStep`/`NavStep`) and
//! numeric reply rows. Split from `resolve.rs` (lane FK-CONSUMER, part b).

use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{NavStep, OpSlot, OutputSlot, QueryRecord, QueryResult};
use shamir_query_types::write::DVal;
use shamir_types::core::interner::Interner;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use super::resolve::field_spelling;

/// Resolve a batch query reference against a `QueryResult` using the typed
/// `NavStep` navigation. Empty steps select the entire result (the records
/// list, or the call/sub-batch `value` when present). There is no path
/// grammar and no parsing anywhere on this path.
///
/// - `QueryResult.value` (CALL / sub-batch / loop results) is navigated
///   directly when present.
/// - Read results navigate the `records` array: `{1:U}` indexes a row, bare
///   `2` (All) fans out over all rows, `{0:F}` reads a document key,
///   `{4:Cₒ}` reads a projected column of a slot-keyed projection row
///   (plain `{0:F}` on a projection row is REFUSED — field and output-slot
///   namespaces are distinct, §A rows 4–10),
///   bare `3` (Count) yields the row count, bare `5` (Identity) resolves
///   the row's canonical base58 record id (refused on id-less rows; never
///   a transparent no-op on ordinary data). Whole projection rows and
///   whole slot-keyed sub-batches resolve absent in the string-keyed
///   `QueryValue` presentation (typed key namespaces are not losslessly
///   representable there).
pub(in crate::query::filter) fn resolve_query_ref_value(
    qr: &QueryResult,
    steps: &[NavStep],
    interner: &Interner,
) -> Option<QueryValue> {
    // Request-directed value (CALL / sub-batch / loop) navigates directly.
    if let Some(value) = &qr.value {
        return navigate_result_value(value, steps, interner);
    }
    // Read result: navigate the records array. Empty steps = entire result.
    if steps.is_empty() {
        let rows: Vec<QueryValue> = qr
            .records
            .iter()
            .map(|record| record_to_query_value(record, interner))
            .collect::<Option<Vec<_>>>()?;
        return Some(QueryValue::List(rows));
    }
    navigate_records(&qr.records, steps, interner)
}

/// Extract a column of values from all records in a QueryResult (the typed
/// form of the old `@alias[].field` column reference): `steps` begin with
/// [`NavStep::All`] and the remainder applies per record. A request-directed
/// `QueryResultValue::Call` carrying an array fans out over its elements too
/// (§A row 7: `All` is list-fanout over whatever list the referenced result
/// exposes — records array or Call array alike); a `Loop` value fans out
/// over every iteration's typed sub-batch (remaining `NestedResult` steps
/// applied per iteration, operation slots preserved). The rest of `value`
/// shapes have no `All` fanout and yield an empty column rather than being
/// silently discarded into a records-only read. Records whose remaining
/// navigation fails are skipped (absent), matching the old `filter_map`
/// semantics.
pub fn resolve_query_ref_column(
    qr: &QueryResult,
    steps: &[NavStep],
    interner: &Interner,
) -> Vec<QueryValue> {
    let Some((NavStep::All, rest)) = steps.split_first() else {
        return Vec::new();
    };
    // A request-directed value drives the fanout by its own shape:
    // - `Call` carrying an array fans out over its elements (§A row 7);
    // - `Loop` fans out over every iteration, applying the remaining typed
    //   steps inside each iteration's slot-keyed sub-batch via
    //   `navigate_sub_batch` (operation slots stay typed — never
    //   stringified; only contract-valid paths like
    //   `All → NestedResult(op) → …` resolve, anything else yields typed
    //   absence per iteration).
    // - every other value shape has no `All` fanout and yields an EMPTY
    //   column rather than silently falling back to the unrelated
    //   `records` array.
    if let Some(value) = &qr.value {
        return match value {
            QueryResultValue::Call(DVal::Array(items)) => items
                .iter()
                .filter_map(|item| navigate_dval(item, rest, interner))
                .collect(),
            QueryResultValue::Loop(iterations) => iterations
                .iter()
                .filter_map(|child| navigate_sub_batch(child.iter(), rest, interner))
                .collect(),
            _ => Vec::new(),
        };
    }
    // Read result: `All` fans out over the records array.
    qr.records
        .iter()
        .filter_map(|record| navigate_record(record, rest, interner))
        .collect()
}

/// Navigate a request-directed `QueryResultValue`.
fn navigate_result_value(
    value: &QueryResultValue,
    steps: &[NavStep],
    interner: &Interner,
) -> Option<QueryValue> {
    use shamir_query_types::read::query_result::QueryResultValue as V;
    match value {
        V::Call(dval) => navigate_dval(dval, steps, interner),
        V::SubBatch(children) => navigate_sub_batch(children.iter(), steps, interner),
        V::Loop(iterations) => match steps.first() {
            Some(NavStep::Index(i)) => {
                let child = iterations.get(*i as usize)?;
                navigate_sub_batch(child.iter(), &steps[1..], interner)
            }
            Some(NavStep::All) => Some(QueryValue::List(
                iterations
                    .iter()
                    .map(|child| navigate_sub_batch(child.iter(), &steps[1..], interner))
                    .collect::<Option<Vec<_>>>()?,
            )),
            _ => None,
        },
        // Unresolved raw msgpack (FW-2 raw-preserved nested results and
        // buffered unresolved payloads alike) and subscription grants are
        // not navigable: a reference cannot navigate into an unresolved
        // nested value — typed refusal.
        V::Unresolved(_) | V::UnresolvedRaw(_) | V::Grant(_) => None,
    }
}

fn navigate_sub_batch<'a>(
    children: impl Iterator<Item = (&'a OpSlot, &'a QueryResult)>,
    steps: &[NavStep],
    interner: &Interner,
) -> Option<QueryValue> {
    let children: std::collections::BTreeMap<u64, &QueryResult> =
        children.map(|(op, qr)| (op.0, qr)).collect();
    match steps.first() {
        Some(NavStep::NestedResult(op)) => {
            let child = children.get(&op.0)?;
            navigate_shamir_result(child, &steps[1..], interner)
        }
        None => {
            // Entire sub-batch value. `QueryValue` maps are STRING-keyed only,
            // so the slot-keyed child namespace (`OpSlot` numeric keys) has
            // no lossless representation; stringifying slots here would cast
            // a typed key into presentation text and let distinct namespaces
            // collide. Fail closed (typed absence) at this local boundary.
            // Exact need: `QueryValue::SlotMap` (u64-keyed) or an equivalent
            // typed slot-key carrier in the shared value type.
            None
        }
        // Any other step has no sub-batch meaning.
        _ => None,
    }
}

/// Navigate typed steps through a `QueryResult`'s records.
fn navigate_shamir_result(
    qr: &QueryResult,
    steps: &[NavStep],
    interner: &Interner,
) -> Option<QueryValue> {
    if let Some(value) = &qr.value {
        return navigate_result_value(value, steps, interner);
    }
    if steps.is_empty() {
        let rows: Vec<QueryValue> = qr
            .records
            .iter()
            .map(|record| record_to_query_value(record, interner))
            .collect::<Option<Vec<_>>>()?;
        return Some(QueryValue::List(rows));
    }
    navigate_records(&qr.records, steps, interner)
}

/// Apply steps across a records array.
fn navigate_records(
    records: &[QueryRecord],
    steps: &[NavStep],
    interner: &Interner,
) -> Option<QueryValue> {
    match steps.first() {
        Some(NavStep::Index(i)) => {
            let record = records.get(*i as usize)?;
            navigate_record(record, &steps[1..], interner)
        }
        Some(NavStep::All) => Some(QueryValue::List(
            records
                .iter()
                .map(|record| navigate_record(record, &steps[1..], interner))
                .collect::<Option<Vec<_>>>()?,
        )),
        Some(NavStep::Count) => Some(QueryValue::Int(records.len() as i64)),
        _ => None,
    }
}

/// Apply the remaining steps within one record.
fn navigate_record(
    record: &QueryRecord,
    steps: &[NavStep],
    interner: &Interner,
) -> Option<QueryValue> {
    use shamir_query_types::read::QueryRecord as R;
    match (record, steps.first()) {
        // `5` (record identity) resolves ONLY the row's record-id metadata;
        // any remaining steps then apply to the id value itself (a plain
        // `Str`). A row without id metadata (generic decoded rows, write
        // rows) has no identity surface and refuses — identity is never a
        // transparent no-op on ordinary data.
        (_, Some(NavStep::Identity)) => {
            let id = record_identity(record)?;
            if steps.len() == 1 {
                Some(id)
            } else {
                navigate_query_value(&id, &steps[1..], interner)
            }
        }
        (R::Direct(value), _) => navigate_query_value(value, steps, interner),
        (R::Projection(values, _), _) => navigate_projection(values, steps, interner),
        (R::Full(dval, _) | R::Result(dval, _), _) => navigate_dval(dval, steps, interner),
        // Read rows carry `InsertedRecord { id, fields }`. Identity is the
        // record's own `id` (consumed at the `Identity` arm above); a plain
        // `Field` step navigates the record's field data (string-keyed
        // `QueryValue` document, resolved by registered spelling); any other
        // step has no write-row meaning.
        (R::Inserted(record), Some(NavStep::Field(_))) => {
            navigate_query_value(&record.fields, steps, interner)
        }
        (R::Inserted(_), _) => None,
        // Legacy/id-keyed rows have no numeric navigation surface.
        (R::IdBytes(_) | R::TypedReply(_), _) => None,
    }
}

/// Canonical base58 record identity of a row, when the row carries it.
fn record_identity(record: &QueryRecord) -> Option<QueryValue> {
    use shamir_query_types::read::QueryRecord as R;
    let id: Option<RecordId> = match record {
        R::Full(_, id) | R::Projection(_, id) | R::Result(_, id) => *id,
        // Write rows: the canonical identity is `InsertedRecord.id`, read
        // directly from the typed record (never fabricated from fields).
        R::Inserted(record) => record.id,
        _ => None,
    };
    id.map(|id| QueryValue::Str(id.to_string()))
}

fn navigate_projection(
    values: &shamir_types::types::common::TMap<OutputSlot, DVal>,
    steps: &[NavStep],
    interner: &Interner,
) -> Option<QueryValue> {
    match steps.first() {
        Some(NavStep::ProjectedColumn(slot)) => {
            let dval = values.get(slot)?;
            navigate_dval(dval, &steps[1..], interner)
        }
        Some(NavStep::Count) => Some(QueryValue::Int(values.len() as i64)),
        // Identity is record metadata and was consumed at the record
        // boundary; it is never a transparent no-op inside a projection.
        // Plain `Field` is REFUSED on a slot-keyed projection row: scanning
        // every slot document for the key would cross the field/output-slot
        // namespace boundary (§A rows 4–10). Projected columns are reachable
        // only through `ProjectedColumn(slot)`.
        Some(NavStep::Field(_)) | Some(NavStep::Identity) => None,
        _ => None,
    }
}

/// Borrowing-step navigation through a `QueryValue`.
pub(crate) fn navigate_query_value(
    mut cur: &QueryValue,
    steps: &[NavStep],
    interner: &Interner,
) -> Option<QueryValue> {
    let mut rest = steps;
    while let Some(step) = rest.first() {
        match step {
            // Identity is record-identity metadata only; inside an ordinary
            // `QueryValue` it is refused (never a transparent no-op).
            NavStep::Identity => return None,
            NavStep::Count => return Some(QueryValue::Int(value_len(cur) as i64)),
            NavStep::Field(id) => {
                let spelling = field_spelling(interner, *id)?;
                cur = match cur {
                    QueryValue::Map(map) => map.get(&spelling)?,
                    _ => return None,
                };
            }
            NavStep::Index(i) => {
                cur = match cur {
                    QueryValue::List(list) => list.get(*i as usize)?,
                    _ => return None,
                };
            }
            NavStep::IndexFromEnd(i) => {
                let idx = i.checked_neg()? as usize;
                if idx == 0 {
                    return None;
                }
                cur = match cur {
                    QueryValue::List(list) => list.get(list.len().checked_sub(idx)?)?,
                    _ => return None,
                };
            }
            NavStep::All => {
                let list = match cur {
                    QueryValue::List(list) => list,
                    _ => return None,
                };
                return Some(QueryValue::List(
                    list.iter()
                        .map(|item| navigate_query_value(item, &rest[1..], interner))
                        .collect::<Option<Vec<_>>>()?,
                ));
            }
            NavStep::ProjectedColumn(_) | NavStep::NestedResult(_) => return None,
        }
        rest = &rest[1..];
    }
    Some(cur.clone())
}

fn value_len(value: &QueryValue) -> usize {
    match value {
        QueryValue::List(list) => list.len(),
        QueryValue::Set(set) => set.len(),
        QueryValue::Map(map) => map.len(),
        QueryValue::Str(s) => s.chars().count(),
        QueryValue::Bin(b) => b.len(),
        _ => 0,
    }
}

/// Walk typed steps through a `DVal` (document keys are native `FieldId`s —
/// no spelling lookup on this path).
fn navigate_dval(mut cur: &DVal, steps: &[NavStep], interner: &Interner) -> Option<QueryValue> {
    let mut rest = steps;
    while let Some(step) = rest.first() {
        match step {
            // Identity is record-identity metadata only; inside a `DVal`
            // operand it is refused (never a transparent no-op).
            NavStep::Identity => return None,
            NavStep::Count => return Some(QueryValue::Int(dval_len(cur) as i64)),
            NavStep::Field(id) => {
                cur = match cur {
                    DVal::Map(map) => map.get(id)?,
                    _ => return None,
                };
            }
            NavStep::Index(i) => {
                cur = match cur {
                    DVal::Array(list) => list.get(*i as usize)?,
                    _ => return None,
                };
            }
            NavStep::IndexFromEnd(i) => {
                let idx = i.checked_neg()? as usize;
                if idx == 0 {
                    return None;
                }
                cur = match cur {
                    DVal::Array(list) => list.get(list.len().checked_sub(idx)?)?,
                    _ => return None,
                };
            }
            NavStep::All => {
                let list = match cur {
                    DVal::Array(list) => list,
                    _ => return None,
                };
                return Some(QueryValue::List(
                    list.iter()
                        .map(|item| navigate_dval(item, &rest[1..], interner))
                        .collect::<Option<Vec<_>>>()?,
                ));
            }
            NavStep::ProjectedColumn(_) | NavStep::NestedResult(_) => return None,
        }
        rest = &rest[1..];
    }
    dval_to_query_value(cur, interner)
}

fn dval_len(value: &DVal) -> usize {
    match value {
        DVal::Array(list) => list.len(),
        DVal::Map(map) => map.len(),
        DVal::Binary(b) => b.len(),
        DVal::String(s) => s.chars().count(),
        _ => 0,
    }
}

/// Convert a literal `DVal` to the presentation `QueryValue`, rendering
/// document keys and reflective keys through their registered spellings.
/// Executable nodes have no literal representation.
pub(crate) fn dval_to_query_value(value: &DVal, interner: &Interner) -> Option<QueryValue> {
    match value {
        DVal::Null => Some(QueryValue::Null),
        DVal::Bool(b) => Some(QueryValue::Bool(*b)),
        DVal::Int(i) => Some(QueryValue::Int(*i)),
        // Canonical unsigned literal (> i64::MAX): exact conversion into
        // the arbitrary-precision integer — never a lossy float or a
        // decimal string cast.
        DVal::Uint(v) => Some(QueryValue::Big(num_bigint::BigInt::from(*v))),
        DVal::Float(f) => Some(QueryValue::F64(*f)),
        DVal::Binary(b) => Some(QueryValue::Bin(b.clone())),
        DVal::String(s) => Some(QueryValue::Str(s.clone())),
        DVal::Array(values) => Some(QueryValue::List(
            values
                .iter()
                .map(|value| dval_to_query_value(value, interner))
                .collect::<Option<Vec<_>>>()?,
        )),
        DVal::Map(values) => {
            let mut out = shamir_types::types::common::new_map_wc(values.len());
            for (id, value) in values.iter() {
                let spelling = field_spelling(interner, *id)?;
                out.insert(spelling, dval_to_query_value(value, interner)?);
            }
            Some(QueryValue::Map(out))
        }
        // Reflective keys are a distinct typed key (repo scope + field id):
        // row 10 prohibits implicit casts to string/integer on the evaluation
        // side, so a reflective key resolves ABSENT here; the SDK renders
        // key values (EXT +2) at its presentation boundary.
        DVal::ReflectiveKey { .. } => None,
        DVal::Executable(_) => None,
    }
}

/// Convert one numeric reply row to its presentation `QueryValue`.
fn record_to_query_value(record: &QueryRecord, interner: &Interner) -> Option<QueryValue> {
    use shamir_query_types::read::QueryRecord as R;
    match record {
        R::Direct(value) => Some(value.clone()),
        R::Full(dval, _) | R::Result(dval, _) => dval_to_query_value(dval, interner),
        // A slot-keyed projection row has no lossless `QueryValue`
        // representation: `QueryValue::Map` is string-keyed only, and
        // stringifying `OutputSlot`s would cast a typed key into presentation
        // text (two distinct slots would also become distinct labels only by
        // accident). Fail closed (typed absence) at this local boundary.
        // Exact need: a slot-keyed carrier in `QueryValue` (e.g.
        // `QueryValue::SlotMap(TMap<u64, QueryValue>)`) owned by the shared
        // crate.
        R::Projection(_, _) => None,
        _ => None,
    }
}
