//! Deterministic materialization accounting, independent of the wire codec.

use crate::query::read::{QueryRecord, QueryResult};
use shamir_engine_query::query::read::value_bytes::ValueBytes;
use shamir_query_types::read::ddl::DdlOpState;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::TypedReplyDto;
use shamir_query_types::wire::codec::with_named_mode;
use shamir_query_types::write::DVal;
use shamir_types::types::common::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

fn dval_bytes(value: &DVal) -> u64 {
    match value {
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Uint(_)
        | DVal::Float(_)
        | DVal::ReflectiveKey { .. } => 9,
        DVal::Binary(bytes) => 9u64.saturating_add(bytes.len() as u64),
        DVal::String(text) => 9u64.saturating_add(text.len() as u64),
        DVal::Array(items) => items.iter().fold(ValueBytes::SHELL, |size, item| {
            size.saturating_add(dval_bytes(item))
        }),
        DVal::Map(fields) => fields.values().fold(
            ValueBytes::SHELL.saturating_add(ValueBytes::ENTRY.saturating_mul(fields.len() as u64)),
            |size, value| size.saturating_add(dval_bytes(value)),
        ),
        DVal::Executable(_) => 64,
    }
}

fn query_result_value_bytes(value: &QueryResultValue) -> u64 {
    match value {
        QueryResultValue::Unresolved(_) => 64,
        // Opaque raw payload: accounted by its byte length, not navigated.
        QueryResultValue::UnresolvedRaw(bytes) => {
            ValueBytes::SHELL.saturating_add(bytes.len() as u64)
        }
        QueryResultValue::Call(dval) => dval_bytes(dval),
        QueryResultValue::SubBatch(children) => {
            children.values().fold(ValueBytes::SHELL, |size, child| {
                size.saturating_add(ResultSize::result(child))
            })
        }
        QueryResultValue::Loop(iterations) => {
            iterations
                .iter()
                .fold(ValueBytes::SHELL, |size, iteration| {
                    size.saturating_add(iteration.values().fold(
                        ValueBytes::SHELL,
                        |size, child| {
                            size.saturating_add(ValueBytes::ENTRY.saturating_add(8))
                                .saturating_add(ResultSize::result(child))
                        },
                    ))
                })
        }
        QueryResultValue::Grant(_) => 64,
    }
}

fn record_id_bytes(id: &Option<RecordId>) -> u64 {
    id.as_ref()
        .map(|id| 43u64.saturating_add(id.to_string().len() as u64))
        .unwrap_or(0)
}

/// One primary export for the estimator and incremental container formula.
pub(in crate::query::batch) struct ResultSize;

impl ResultSize {
    // Result shell 32 + records list shell/entries + 32 per record + record
    // payload. The value-walk constants live in shamir-engine-query's
    // `ValueBytes`; `value` and `sequence` delegate to it. Optional metadata
    // pays a conservative fixed shell plus dynamic strings.
    // This is bytes materialized by execution, not serialized response length,
    // allocator capacity or live RSS: filtering/dropping never gives bytes back.
    pub(in crate::query::batch) const SHELL: u64 = ValueBytes::SHELL;
    pub(in crate::query::batch) const ENTRY: u64 = ValueBytes::ENTRY;

    pub(in crate::query::batch) fn value(value: &QueryValue) -> u64 {
        ValueBytes::value(value)
    }

    pub(in crate::query::batch) fn sequence(len: usize) -> u64 {
        ValueBytes::sequence(len)
    }

    /// One typed reply record's materialized charge, independent of the wire
    /// codec the reply is later written with.
    ///
    /// A typed reply's own `Serialize` selects the numeric `{id: payload}`
    /// envelope in wire mode, and that envelope's unsigned key is not a
    /// `QueryValue` map key — a mode-dependent conversion therefore collapses
    /// the whole payload to a bare `Null`, which would free the bytes of
    /// exactly the families whose payloads grow (status rows, changes-since
    /// events, migration plans). The NAMED payload view is charged instead, so
    /// the estimate stays the codec-independent materialization figure this
    /// module promises. The conversion cannot fail for the registered DTOs
    /// (structs of scalars, strings, lists and enums); a future payload that
    /// did fail would surface as an undercharge, which the typed-reply
    /// byte-budget oracle refuses by asserting the charge covers the record's
    /// encoded length in both modes.
    pub(in crate::query::batch) fn typed_reply(reply: &TypedReplyDto) -> u64 {
        let payload =
            with_named_mode(|| crate::query::batch::query_value_serializer::to_query_value(reply))
                .unwrap_or(QueryValue::Null);
        ValueBytes::row_bytes(&payload)
    }

    pub(in crate::query::batch) fn result(result: &QueryResult) -> u64 {
        // Destructure exhaustively so additions to QueryResult require review.
        let QueryResult {
            receipt,
            records,
            stats,
            pagination,
            value,
            explain,
            skipped: _,
            versions,
            corrupt_records,
            op_id,
            ddl_status,
        } = result;
        let mut size = 32u64.saturating_add(Self::sequence(records.len()));
        if let Some(receipt) = receipt {
            size = size.saturating_add(crate::query::batch::receipts::receipt_size(receipt));
        }
        for record in records {
            size = size.saturating_add(32);
            size = size.saturating_add(match record {
                QueryRecord::Direct(v) => Self::value(v),
                QueryRecord::IdBytes(v) => 24u64.saturating_add(v.len() as u64),
                QueryRecord::Inserted(v) => {
                    let mut size = Self::value(&v.fields);
                    if let Some(id) = &v.id {
                        size = size.saturating_add(43 + id.to_string().len() as u64);
                        if !matches!(&v.fields, QueryValue::Map(_)) {
                            size = size.saturating_add(Self::SHELL + Self::ENTRY + 6);
                        }
                    }
                    size
                }
                QueryRecord::TypedReply(reply) => Self::typed_reply(reply),
                QueryRecord::Full(value, id) => {
                    dval_bytes(value).saturating_add(record_id_bytes(id))
                }
                QueryRecord::Projection(values, id) => {
                    let payload = values
                        .values()
                        .fold(0u64, |size, value| size.saturating_add(dval_bytes(value)));
                    payload.saturating_add(record_id_bytes(id))
                }
                QueryRecord::Result(value, id) => {
                    dval_bytes(value).saturating_add(record_id_bytes(id))
                }
            });
        }
        if let Some(value) = value {
            size = size.saturating_add(query_result_value_bytes(value));
        }
        if let Some(stats) = stats {
            size = size.saturating_add(256);
            if let Some(index) = &stats.index_used {
                size = size.saturating_add(index.len() as u64);
            }
        }
        // PaginationInfo has only optional u64s and bools, no cursor payload.
        if pagination.is_some() {
            size = size.saturating_add(320);
        }
        if let Some(explain) = explain {
            size = size.saturating_add(256);
            if let Some(index) = &explain.index_used {
                size = size.saturating_add(index.len() as u64);
            }
        }
        if let Some(versions) = versions {
            size = size
                .saturating_add(Self::sequence(versions.len()))
                .saturating_add(16u64.saturating_mul(versions.len() as u64));
        }
        size = size.saturating_add(Self::sequence(corrupt_records.len()));
        for record in corrupt_records {
            // The table is the only unbounded field; RecordId is 16 bytes
            // (at most 22 base58 bytes), covered by the fixed 128-byte shell.
            size = size
                .saturating_add(128)
                .saturating_add(record.table.len() as u64);
        }
        if op_id.is_some() {
            size = size.saturating_add(40);
        }
        if let Some(status) = ddl_status {
            size = size.saturating_add(128);
            match status {
                DdlOpState::Failed { .. } => {
                    size = size.saturating_add(16);
                }
                DdlOpState::InProgress
                | DdlOpState::Succeeded { .. }
                | DdlOpState::SucceededViaCrashRecovery { .. }
                | DdlOpState::Unknown => {}
            }
        }
        size
    }

    /// Newly assembled alias map and serialized result envelopes only. Inner
    /// payloads (including nested Batch/ForEach values) were charged at dispatch;
    /// do not traverse them again. Empty maps and empty records lists still pay.
    pub(in crate::query::batch) fn assembled(results: &TMap<OpSlot, QueryResult>) -> u64 {
        let mut size = Self::SHELL;
        for (_slot, result) in results {
            size = size
                .saturating_add(Self::ENTRY + 8)
                .saturating_add(Self::SHELL)
                .saturating_add(Self::ENTRY + 7) // records key
                .saturating_add(Self::sequence(result.records.len()));
            for (key, present) in [
                ("receipt", result.receipt.is_some()),
                ("stats", result.stats.is_some()),
                ("pagination", result.pagination.is_some()),
                ("value", result.value.is_some()),
                ("explain", result.explain.is_some()),
                ("skipped", result.skipped),
                ("versions", result.versions.is_some()),
                ("corrupt_records", !result.corrupt_records.is_empty()),
                ("op_id", result.op_id.is_some()),
                ("ddl_status", result.ddl_status.is_some()),
            ] {
                if present {
                    size = size.saturating_add(Self::ENTRY + key.len() as u64);
                }
            }
        }
        size
    }
}
