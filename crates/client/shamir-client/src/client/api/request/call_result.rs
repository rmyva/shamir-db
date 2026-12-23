//! Class-(a) user-data map projection for Call results: `DVal::Map` keys
//! are `K(F)` field ids, translated back to field spellings through the
//! producing repo's delivered dictionary (field-id-wire §B.4).
//!
//! A missing id triggers ONE explicit refresh of the producing repo and a
//! retry of the decode; a second miss is a typed protocol failure. The
//! tree walk preserves absence (`None`) and present nil (`Some(Null)`) and
//! recurses through maps nested in arrays.

use std::sync::Arc;

use shamir_query_builder::batch::Batch;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::{QueryResult, QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::OpSlot;
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

use crate::client::Client;
use crate::error::ClientError;
use crate::interner_cache::FieldMap;

/// Why a `DVal` tree could not be translated to a name-keyed `QueryValue`.
enum TranslateFailure {
    /// The field id is not present in the current dictionary mirror.
    MissingFieldId(u64),
    /// Executable operands and reflective keys have no Call value form.
    UnsupportedNode,
}

/// The delivered dictionary mirror for `(db, repo)`, or an empty mirror
/// when none was delivered (a miss then drives the one allowed refresh).
fn lookup_mirror(client: &Client, db: &str, repo: &str) -> Arc<FieldMap> {
    match client.repo_dictionary(db, repo) {
        Some((_, map)) => map,
        None => Arc::new(FieldMap::new()),
    }
}

fn translate_dval(value: &DVal, fields: &FieldMap) -> Result<QueryValue, TranslateFailure> {
    match value {
        DVal::Null => Ok(QueryValue::Null),
        DVal::Bool(v) => Ok(QueryValue::Bool(*v)),
        DVal::Int(v) => Ok(QueryValue::Int(*v)),
        DVal::Uint(v) => Ok(QueryValue::from(*v)),
        DVal::Float(v) => Ok(QueryValue::F64(*v)),
        DVal::Binary(v) => Ok(QueryValue::Bin(v.clone())),
        DVal::String(v) => Ok(QueryValue::Str(v.clone())),
        DVal::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(translate_dval(item, fields)?);
            }
            Ok(QueryValue::List(out))
        }
        DVal::Map(entries) => {
            let mut out = shamir_collections::new_map();
            for (id, item) in entries {
                let name = fields
                    .name_of(id.get())
                    .ok_or(TranslateFailure::MissingFieldId(id.get()))?;
                out.insert(name, translate_dval(item, fields)?);
            }
            Ok(QueryValue::Map(out))
        }
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => Err(TranslateFailure::UnsupportedNode),
    }
}

async fn decode_call_dval(
    client: &Client,
    db: &str,
    repo: &str,
    value: &DVal,
) -> Result<QueryValue, ClientError> {
    let mirror = lookup_mirror(client, db, repo);
    match translate_dval(value, &mirror) {
        Ok(translated) => Ok(translated),
        Err(TranslateFailure::UnsupportedNode) => Err(ClientError::Protocol(format!(
            "call result for (db={db}, repo={repo}) contains an executable or reflective node"
        ))),
        Err(TranslateFailure::MissingFieldId(missing)) => {
            // §B.4: one explicit refresh of the producing repo, then one
            // retry of the buffered decode; a second miss fails closed.
            client.refresh_repo(db, repo).await?;
            let mirror = lookup_mirror(client, db, repo);
            translate_dval(value, &mirror).map_err(|failure| match failure {
                TranslateFailure::MissingFieldId(id) => ClientError::Protocol(format!(
                    "call result field id {id} is not in the dictionary of repo '{repo}' after one refresh (first missing id was {missing})"
                )),
                TranslateFailure::UnsupportedNode => ClientError::Protocol(format!(
                    "call result for (db={db}, repo={repo}) contains an executable or reflective node"
                )),
            })
        }
    }
}

fn call_dval_from_value(value: &QueryResultValue) -> Result<DVal, ClientError> {
    match value {
        QueryResultValue::Call(dval) => Ok(dval.clone()),
        QueryResultValue::Unresolved(_) | QueryResultValue::UnresolvedRaw(_) => {
            let resolved = value
                .clone()
                .resolve(QueryResultValueKind::Call)
                .map_err(|error| {
                    ClientError::Protocol(format!("call result value decode: {error}"))
                })?;
            match resolved {
                QueryResultValue::Call(dval) => Ok(dval),
                _ => Err(ClientError::Protocol(
                    "call result value is not a Call value".into(),
                )),
            }
        }
        QueryResultValue::SubBatch(_) | QueryResultValue::Loop(_) | QueryResultValue::Grant(_) => {
            Err(ClientError::Protocol(
                "call result value is not a Call value".into(),
            ))
        }
    }
}

impl Client {
    /// Project one already-decoded Call result `DVal` tree into a
    /// name-keyed [`QueryValue`].
    ///
    /// Every `DVal::Map` member keyed by a `K(F)` field id is translated
    /// back to its field spelling through the producing repo's delivered
    /// dictionary. An id missing from the mirror triggers ONE explicit
    /// refresh of `repo` and a retry of the decode; a second miss is a
    /// typed [`ClientError::Protocol`] failure (field-id-wire §B.4).
    pub async fn decode_call_value(
        &self,
        db: &str,
        repo: &str,
        value: &DVal,
    ) -> Result<QueryValue, ClientError> {
        decode_call_dval(self, db, repo, value).await
    }

    /// Project a Call [`QueryResult`]: an absent `value` stays `None`, a
    /// present nil stays `Some(QueryValue::Null)`, and every `DVal::Map`
    /// is translated through the producing repo's delivered dictionary
    /// (one refresh on a missing id, then `ClientError::Protocol`).
    pub async fn decode_call_result(
        &self,
        db: &str,
        repo: &str,
        result: &QueryResult,
    ) -> Result<Option<QueryValue>, ClientError> {
        let Some(value) = &result.value else {
            return Ok(None);
        };
        let dval = call_dval_from_value(value)?;
        decode_call_dval(self, db, repo, &dval).await.map(Some)
    }

    /// Invoke a stored function in `repo` through the query builder and
    /// return its Call result projected with field spellings.
    pub async fn call(
        &self,
        db: &str,
        repo: &str,
        name: &str,
        params: impl IntoIterator<Item = impl Into<FilterValue>>,
    ) -> Result<QueryValue, ClientError> {
        const CALL_ALIAS: &str = "call";
        let mut batch = Batch::new();
        let slot = OpSlot(batch.call_in_repo(CALL_ALIAS, name, repo, params).slot());
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        let response = self.execute(db, batch).await?;
        let result = response.results.get(&slot).ok_or_else(|| {
            ClientError::Protocol(format!(
                "call result for op slot {} missing from batch response",
                slot.0
            ))
        })?;
        self.decode_call_result(db, repo, result)
            .await?
            .ok_or_else(|| ClientError::Protocol("call result carries no value".into()))
    }
}
