//! A refusal: its code, what it left, and whether to repeat the request.

use std::fmt;

use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::value::QueryValue;

use crate::{NamedError, NamedErrorKind, Outcome};

/// Kinds of a reply that refuse the request.
const REFUSALS: [&str; 2] = ["error", "as_of_visibility_timeout"];

/// What the server answers instead of a result. It knows the request, so
/// `outcome` and `retryable` are its words and not derived from the code.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct NamedRefusal {
    /// The word of the code, such as `validation` or `hmac_required`.
    pub code: String,
    pub message: String,
    /// What the request left on the server.
    pub outcome: Outcome,
    /// Whether the same request can succeed later, with nothing else done.
    pub retryable: bool,
    /// All of the reply: `fault`, `details` with the refused fields by name,
    /// `transaction`, `request_id`.
    pub reply: QueryValue,
}

impl NamedRefusal {
    /// The code as a type; `None` for one of a newer server.
    pub fn fault_code(&self) -> Option<WireFaultCode> {
        WireFaultCode::from_label(&self.code)
    }
}

/// Why a reply gives no result.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum NamedReplyError {
    /// The server refused the request, or cannot say that all of it was done.
    Refused(Box<NamedRefusal>),
    /// The text is no named reply. The request has run by then.
    Unreadable(NamedError),
}

impl NamedReplyError {
    /// What the request left on the server.
    pub fn outcome(&self) -> Outcome {
        match self {
            Self::Refused(refusal) => refusal.outcome,
            Self::Unreadable(_) => Outcome::Unknown,
        }
    }

    /// Whether the same request can be sent again.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Refused(refusal) if refusal.retryable)
    }
}

impl From<NamedError> for NamedReplyError {
    fn from(error: NamedError) -> Self {
        Self::Unreadable(error)
    }
}

impl fmt::Display for NamedReplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(refusal) => write!(
                f,
                "{}: {} (outcome {})",
                refusal.code,
                refusal.message,
                refusal.outcome.as_str()
            ),
            Self::Unreadable(error) => write!(f, "the reply cannot be read: {error}"),
        }
    }
}

impl std::error::Error for NamedReplyError {}

pub(super) fn is_refusal(kind: &str) -> bool {
    REFUSALS.contains(&kind)
}

/// The refusal in `reply`. What a newer server says otherwise proves nothing, and
/// neither does an outcome that the state of its transaction contradicts.
pub(super) fn refusal(reply: QueryValue) -> NamedReplyError {
    let text = |name: &str| reply.get(name).and_then(QueryValue::as_str);
    let Some(code) = text("code") else {
        return NamedReplyError::Unreadable(NamedError::new(
            NamedErrorKind::Shape,
            "$.code",
            "a refusal names its reason in this member",
        ));
    };
    let transaction = reply.get("transaction").filter(|value| !value.is_null());
    let outcome = text("outcome").and_then(Outcome::from_word);
    let outcome = outcome.filter(|told| {
        let status = transaction.map(|transaction| transaction.get("status"));
        match status.map(|status| status.and_then(QueryValue::as_str)) {
            None => true,
            Some(Some("aborted")) => *told == Outcome::NotApplied,
            Some(Some("committed")) => *told == Outcome::Applied,
            // `indeterminate`, or a word of a newer server.
            Some(_) => false,
        }
    });
    let outcome = outcome.unwrap_or(Outcome::Unknown);
    let may_repeat = reply.get("retryable").and_then(QueryValue::as_bool) == Some(true);
    NamedReplyError::Refused(Box::new(NamedRefusal {
        code: code.to_owned(),
        message: text("message").unwrap_or(code).to_owned(),
        outcome,
        // What may have changed something is not repeated, whatever the reply says.
        retryable: may_repeat && outcome == Outcome::NotApplied,
        reply,
    }))
}
