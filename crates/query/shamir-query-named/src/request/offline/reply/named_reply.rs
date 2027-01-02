//! The reply to a request that was carried out.

use std::fmt::{Arguments, Write};

use shamir_types::types::value::QueryValue;

use super::refusal::{is_refusal, refusal, NamedReplyError};
#[cfg(feature = "testsupport")]
use super::rewrite::rewrite;
use super::value::value;
use super::NamedResult;
use crate::json::{clip, parse, Place};
use crate::{NamedError, NamedErrorKind};

/// A reply that says the request was carried out. A refusal is the error of
/// [`Self::parse`].
///
/// Values are exact: an integer above `i64` is [`QueryValue::Big`], bytes are
/// [`QueryValue::Bin`], a float is one also when it is whole. A record becomes a
/// type of the program with [`from_query_value`](crate::from_query_value). It gives
/// an integer above `i64` as a text and any other as a number, so a column with both
/// needs `get`, or an untagged enum of `i64` and `String`.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedReply(QueryValue);

impl NamedReply {
    /// Read the JSON text of a reply: `structuredContent` of the tool `request`,
    /// which the Rust client of mcp-jack gives as a value (`to_string` is its
    /// text).
    pub fn parse(text: &str) -> Result<Self, NamedReplyError> {
        let at = &Place::ROOT;
        let reply = value(&parse(text.as_bytes())?, at)?;
        let kind = reply.get("kind").and_then(QueryValue::as_str);
        let kind = kind.ok_or_else(|| {
            NamedError::new(
                NamedErrorKind::Shape,
                "$.kind",
                "a reply names itself in this member",
            )
        })?;
        if is_refusal(kind) {
            return Err(refusal(reply));
        }
        require_commits(kind, &reply)?;
        Ok(Self(reply))
    }

    /// TEST-ONLY: the reply as named text again.
    #[cfg(feature = "testsupport")]
    #[doc(hidden)]
    pub fn rewritten(&self) -> Result<String, NamedError> {
        rewrite(&self.0)
    }

    #[cfg(test)]
    pub(crate) fn test_value(&self) -> &QueryValue {
        &self.0
    }

    /// What the reply is, such as `batch`, `tx_opened` or `cursor_page`.
    pub fn kind(&self) -> &str {
        let kind = self.get("kind").and_then(QueryValue::as_str);
        kind.unwrap_or_default()
    }

    /// Any member of the reply, such as `record`, `transaction` or `status`.
    pub fn get(&self, member: &str) -> Option<&QueryValue> {
        self.0.get(member)
    }

    /// A member that is an unsigned number, such as `tx_handle` or `cursor_id`.
    pub fn number(&self, member: &str) -> Option<u64> {
        match self.get(member)? {
            QueryValue::Int(value) => u64::try_from(*value).ok(),
            QueryValue::Big(value) => value.to_string().parse().ok(),
            _ => None,
        }
    }

    /// The result of the operation `alias` of a batch. There is none when it was
    /// not asked for (`return_only`, a silent entry).
    pub fn result(&self, alias: &str) -> Option<NamedResult<'_>> {
        NamedResult::among(self.get("response")?.get("results")?, alias)
    }

    /// The lines of `read_log` or the records of `read_audit`, in the order of the
    /// server. The `details` of an audit record are a value like any other.
    pub fn records(&self) -> &[QueryValue] {
        let records = self.get("records").and_then(QueryValue::as_array);
        records.map_or(&[], Vec::as_slice)
    }

    /// The rows of a cursor.
    pub fn page(&self) -> Option<NamedResult<'_>> {
        self.get("page").map(NamedResult::of)
    }
}

/// The server tells of a success only when its transaction was committed. Another
/// status proves no commit, so the reply is not taken for one.
fn require_commits(kind: &str, reply: &QueryValue) -> Result<(), NamedError> {
    if kind == "tx_committed" {
        let transaction = reply.get("transaction").unwrap_or(&QueryValue::Null);
        return require_commit(transaction, "$.transaction");
    }
    let Some(response) = reply.get("response") else {
        return Ok(());
    };
    if let Some(transaction) = response.get("transaction") {
        require_commit(transaction, "$.response.transaction")?;
    }
    match response.get("results") {
        Some(results) => require_receipts(results, &mut "$.response.results".to_owned()),
        None => Ok(()),
    }
}

fn require_commit(transaction: &QueryValue, at: &str) -> Result<(), NamedError> {
    let status = transaction.get("status").and_then(QueryValue::as_str);
    if status == Some("committed") {
        return Ok(());
    }
    Err(NamedError::new(
        NamedErrorKind::Shape,
        format!("{at}.status"),
        "a reply of success tells of a committed transaction only",
    ))
}

/// The receipts of the operations of one body, and of the bodies they ran. `at`
/// grows and is cut back: a copy of it per result would cost the length of an
/// alias times the number of results under it.
fn require_receipts(results: &QueryValue, at: &mut String) -> Result<(), NamedError> {
    for (alias, result) in results.as_object().into_iter().flatten() {
        let start = at.len();
        push_step(at, format_args!("[{:?}]", clip(alias)));
        if let Some(receipt) = result.get("receipt") {
            let end = at.len();
            at.push_str(".receipt");
            require_commit(receipt, at)?;
            at.truncate(end);
        }
        at.push_str(".value");
        match result.get("value") {
            Some(QueryValue::List(turns)) => {
                for (turn, results) in turns.iter().enumerate() {
                    if is_body(results) {
                        let end = at.len();
                        push_step(at, format_args!("[{turn}]"));
                        require_receipts(results, at)?;
                        at.truncate(end);
                    }
                }
            }
            Some(results) if is_body(results) => require_receipts(results, at)?,
            _ => {}
        }
        at.truncate(start);
    }
    Ok(())
}

fn push_step(at: &mut String, step: Arguments<'_>) {
    // Writing into a `String` does not fail.
    let _ = at.write_fmt(step);
}

/// Whether a `value` holds results. The reply does not say so, a function can
/// return any value; every result has its records, and a receipt its transaction.
fn is_body(value: &QueryValue) -> bool {
    let is_result = |result: &QueryValue| {
        let records = result.get("records").and_then(QueryValue::as_array);
        let receipt = result.get("receipt");
        records.is_some() && receipt.is_none_or(|receipt| receipt.get("tx_id").is_some())
    };
    value
        .as_object()
        .is_some_and(|results| results.values().all(is_result))
}
