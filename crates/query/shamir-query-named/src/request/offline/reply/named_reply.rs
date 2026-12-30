//! The reply to a request that was carried out.

use shamir_types::types::value::QueryValue;

use super::refusal::{is_refusal, refusal, NamedReplyError};
use super::value::value;
use super::NamedResult;
use crate::json::{parse, Place};
use crate::{NamedError, NamedErrorKind};

/// A reply that says the request was carried out. A refusal is the error of
/// [`Self::parse`].
///
/// Values are exact: an integer above `i64` is [`QueryValue::Big`], bytes are
/// [`QueryValue::Bin`], a float is one also when it is whole. A record becomes a
/// type of the program with
/// [`from_query_value`](crate::from_query_value).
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

    /// The rows of a cursor.
    pub fn page(&self) -> Option<NamedResult<'_>> {
        self.get("page").map(NamedResult::of)
    }
}

/// The server tells of a success only when its transaction was committed. Another
/// status proves no commit, so the reply is not taken for one.
fn require_commits(kind: &str, reply: &QueryValue) -> Result<(), NamedError> {
    let require = |transaction: &QueryValue, path: String| {
        let status = transaction.get("status").and_then(QueryValue::as_str);
        if status == Some("committed") {
            return Ok(());
        }
        Err(NamedError::new(
            NamedErrorKind::Shape,
            path,
            "a reply of success tells of a committed transaction only",
        ))
    };
    if kind == "tx_committed" {
        let transaction = reply.get("transaction").unwrap_or(&QueryValue::Null);
        return require(transaction, "$.transaction.status".to_owned());
    }
    let Some(response) = reply.get("response") else {
        return Ok(());
    };
    if let Some(transaction) = response.get("transaction") {
        require(transaction, "$.response.transaction.status".to_owned())?;
    }
    let results = response.get("results").and_then(QueryValue::as_object);
    for (alias, result) in results.into_iter().flatten() {
        if let Some(receipt) = result.get("receipt") {
            require(
                receipt,
                format!("$.response.results[{alias:?}].receipt.status"),
            )?;
        }
    }
    Ok(())
}
