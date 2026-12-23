use crate::query::batch::{BatchError, ExecScope, QueryEntry};
use crate::query::read::{QueryRecord, QueryResult, QueryStats};
use crate::query::write::WriteResult;
use num_bigint::Sign;
use shamir_query_types::batch::TransactionInfo;
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_query_types::write::DVal;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

/// Exact `BigInt` -> `DVal` integer conversion: `Int` when it fits `i64`,
/// `Uint` when positive and above `i64::MAX` but within `u64::MAX`.
/// `None` when the value does not fit an exact integer DVal.
fn dval_from_bigint(big: &num_bigint::BigInt) -> Option<DVal> {
    let sign = big.sign();
    if sign == Sign::NoSign {
        return Some(DVal::Int(0));
    }
    let mut digits = big.iter_u64_digits();
    let lo = digits.next().unwrap_or(0);
    match (sign, digits.next()) {
        (Sign::Plus, None) => {
            if lo <= i64::MAX as u64 {
                Some(DVal::Int(lo as i64))
            } else {
                Some(DVal::Uint(lo))
            }
        }
        (Sign::Minus, None) if lo <= (i64::MAX as u64) + 1 => {
            Some(DVal::Int((lo as i64).wrapping_neg()))
        }
        _ => None,
    }
}

/// Best-effort `QueryValue` -> `DVal` conversion. Returns `None` when the
/// value (or any nested member) cannot be represented exactly; callers omit
/// such values instead of failing a receipt that is already committed.
fn dval_from_query_value(value: QueryValue, interner: &Interner) -> Option<DVal> {
    match value {
        QueryValue::Null => Some(DVal::Null),
        QueryValue::Bool(v) => Some(DVal::Bool(v)),
        QueryValue::Int(v) => Some(DVal::Int(v)),
        QueryValue::F64(v) => Some(DVal::Float(v)),
        QueryValue::Str(v) => Some(DVal::String(v)),
        QueryValue::Bin(v) => Some(DVal::Binary(v)),
        QueryValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(dval_from_query_value(item, interner)?);
            }
            Some(DVal::Array(out))
        }
        QueryValue::Map(map) => {
            let mut out = TMap::default();
            for (key, item) in map {
                let ind = match interner.get_ind(&key) {
                    Some(ind) => ind,
                    // SET writes attach `_created` metadata; like any
                    // unregistered name it is omitted.
                    None => continue,
                };
                let Some(id) = FieldId::new(ind.id()) else {
                    continue;
                };
                let Some(dv) = dval_from_query_value(item, interner) else {
                    continue;
                };
                out.insert(id, dv);
            }
            Some(DVal::Map(out))
        }
        QueryValue::Big(ref big) => dval_from_bigint(big),
        // Decimal and Set carriers have no exact DVal representation.
        QueryValue::Dec(_) | QueryValue::Set(_) => None,
    }
}

/// Preserve row encoding while attaching receipts without a second row map.
pub(in crate::query::batch) fn write_result_to_query_result_with_encoding(
    wr: WriteResult,
    interner: &Interner,
) -> Result<QueryResult, BatchError> {
    let records = wr
        .records
        .into_iter()
        .filter_map(|rec| {
            // Conversion must never fail after commit: rows/members that
            // cannot be represented are omitted individually. A top-level
            // non-map scalar that is unrepresentable omits only that output
            // row; the receipt, stats and other rows survive. Representable
            // map rows keep their record id via `QueryRecord::dml_output`;
            // representable scalar rows become `QueryRecord::Result`.
            let dval = dval_from_query_value(rec.fields, interner)?;
            Some(match dval {
                dv @ DVal::Map(_) => QueryRecord::dml_output(dv, rec.id).ok()?,
                dv => QueryRecord::Result(dv, rec.id),
            })
        })
        .collect::<Vec<_>>();
    Ok(QueryResult::with_stats(
        records,
        QueryStats {
            index_used: None,
            records_scanned: wr.affected,
            records_returned: wr.affected,
            execution_time_us: wr.execution_time_us,
        },
    ))
}

/// Reserve nested receipt shells before the commit decision, never turn a
/// known publication into a resource-limit error while attaching metadata.
pub(in crate::query::batch) fn reserve(
    results: &TMap<OpSlot, QueryResult>,
    queries: &TMap<OpSlot, QueryEntry>,
    depth: usize,
    scope: &ExecScope,
) -> Result<(), BatchError> {
    if depth > 0 && scope.enforce_result_size() {
        for (alias, result) in results {
            if !result.skipped && queries.get(alias).is_some_and(|entry| entry.op.is_write()) {
                scope.charge_bytes(1024)?;
            }
        }
    }
    Ok(())
}

pub(in crate::query::batch) fn receipt_size(receipt: &TransactionInfo) -> u64 {
    512u64
        .saturating_add(8)
        .saturating_add(receipt.error.as_ref().map_or(0, |_| 16))
        .saturating_add(receipt.reason.as_ref().map_or(0, |_| 16))
}
