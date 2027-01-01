//! Running a document command: by name, inside the open transaction or
//! through a server cursor. Rows come back keyed by field names.

use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use shamir_client::{fault_is_retryable, Client};
use shamir_query_builder::batch::Handle;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord};

use super::command::{DataKind, DataWork};
use super::document::{BatchDoc, OpDoc};
use super::tx::OpenTx;
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// Most rows one cursor read returns.
const MAX_CURSOR_ROWS: usize = 10_000;

impl DataWork {
    /// cancel-safe: NO — a sent write may still execute.
    pub(in crate::shell) async fn run(
        self,
        client: &SessionClient,
        tx: &mut Option<OpenTx>,
    ) -> Result<Value, ShellError> {
        let doc = self.doc.as_ref().ok_or(ShellError::DocumentRequired)?;
        let db = self.database.as_str();
        let sdk = client.sdk();
        if let Some(page_size) = self.page_size {
            return scan(sdk, db, doc, page_size).await;
        }
        let (response, handles, in_tx) = match tx {
            Some(open) => {
                if open.db != db {
                    return Err(ShellError::TransactionState);
                }
                let batch = sdk
                    .prepare_named(db, |batch, names| doc.build(batch, names))
                    .await
                    .map_err(request_error)?;
                let response = sdk
                    .tx_execute(db, open.handle, batch.request().clone())
                    .await
                    .map_err(request_error)?;
                let response = sdk
                    .name_response(&batch, response)
                    .await
                    .map_err(request_error)?;
                (response, batch.handles().clone(), true)
            }
            None => {
                let reply = sdk
                    .execute_named(db, |batch, names| doc.build(batch, names))
                    .await
                    .map_err(request_error)?;
                (reply.response, reply.handles, false)
            }
        };
        let committed = response
            .transaction
            .as_ref()
            .is_some_and(|info| info.is_committed());
        if doc.transaction && !in_tx && !committed {
            let retryable = response
                .transaction
                .as_ref()
                .and_then(|info| info.abort_reason())
                .is_some_and(|reason| fault_is_retryable(reason.code()));
            return Err(ShellError::TransactionAborted { retryable });
        }
        let mut results = per_op(&response, &handles, doc)?;
        let mut out = if self.kind == DataKind::Apply {
            let mut out = Map::new();
            out.insert("results".into(), Value::Array(results));
            out
        } else {
            match results.pop() {
                Some(Value::Object(single)) => single,
                _ => return Err(ShellError::Server),
            }
        };
        if in_tx {
            out.insert("in_transaction".into(), Value::Bool(true));
        } else if doc.transaction {
            out.insert("committed".into(), Value::Bool(true));
        }
        Ok(Value::Object(out))
    }
}

fn per_op(
    response: &BatchResponse,
    handles: &[Handle],
    doc: &BatchDoc,
) -> Result<Vec<Value>, ShellError> {
    handles
        .iter()
        .zip(&doc.ops)
        .map(|(handle, op)| {
            let write = !matches!(op, OpDoc::Query(_) | OpDoc::Call(_));
            op_result(response, handle, write)
        })
        .collect()
}

fn op_result(response: &BatchResponse, handle: &Handle, write: bool) -> Result<Value, ShellError> {
    let result = response
        .results
        .get(&OpSlot(handle.slot()))
        .ok_or(ShellError::Server)?;
    let rows = result
        .records
        .iter()
        .map(row)
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Map::new();
    if write {
        if let Some(stats) = &result.stats {
            out.insert(
                "affected".into(),
                Value::String(stats.records_returned.to_string()),
            );
        }
    }
    out.insert("rows".into(), Value::Array(rows));
    if let Some(pagination) = &result.pagination {
        out.insert("pagination".into(), output::serialized(pagination)?);
    }
    if let Some(versions) = &result.versions {
        out.insert("versions".into(), output::serialized(versions)?);
    }
    if let Some(explain) = &result.explain {
        out.insert("explain".into(), output::serialized(explain)?);
    }
    if !result.corrupt_records.is_empty() {
        out.insert(
            "corrupt_records".into(),
            output::serialized(&result.corrupt_records)?,
        );
    }
    Ok(Value::Object(out))
}

fn row(record: &QueryRecord) -> Result<Value, ShellError> {
    match record {
        QueryRecord::Direct(value) => output::value(value),
        QueryRecord::Inserted(inserted) => output::value(&inserted.fields),
        _ => Err(ShellError::Server),
    }
}

/// `CreateCursor`, `FetchNext` and `CancelCursor` over one query.
async fn scan(sdk: &Client, db: &str, doc: &BatchDoc, page_size: u32) -> Result<Value, ShellError> {
    let [OpDoc::Query(query)] = doc.ops.as_slice() else {
        return Err(ShellError::Usage);
    };
    // The cursor makes the pages itself.
    if query.has_page() {
        return Err(ShellError::Usage);
    }
    let mut stream = sdk
        .open_cursor_named(db, page_size, |names| query.build(names))
        .await
        .map_err(request_error)?;
    let mut rows = Vec::new();
    let mut truncated = false;
    while let Some(record) = stream.next().await {
        if rows.len() == MAX_CURSOR_ROWS {
            truncated = true;
            break;
        }
        rows.push(row(&record.map_err(request_error)?)?);
    }
    stream.close().await.map_err(request_error)?;
    Ok(json!({ "rows": rows, "rows_truncated": truncated }))
}
