//! A refusal of this listener, in the form of the server's own: `NAMED_FORM.md`
//! of `shamir-query-named`, section 14. It has the members `outcome` and
//! `retryable` in the same sense, and `request_id` beside them.

use std::borrow::Cow;

use serde::Serialize;
use serde_json::Value;
use shamir_query_named::server::passes_later;
use shamir_query_named::{NamedError, NamedErrorKind, Outcome};
use shamir_query_types::wire::WireFaultCode;

use super::super::identity::SessionRefusal;

/// The longest refusal without a limit of its own; every allowed reply limit has
/// room for it.
pub(in crate::engine::server::jack) const MAX_REFUSAL_BYTES: usize = 768;

/// Bytes kept free beside a message: the other members and a few escapes.
const FRAME_BYTES: usize = 288;

/// Said instead of a message whose escapes do not fit.
const TOO_LONG: &str = "refused; the reason is too long to be shown";

/// Why the caller gets no ordinary reply. The message is for the caller only:
/// it may repeat a part of the request and is never logged.
#[derive(Debug)]
pub(in crate::engine::server::jack) struct Refusal {
    code: WireFaultCode,
    message: Cow<'static, str>,
    outcome: Outcome,
    retryable: bool,
    has_run: bool,
    max_bytes: usize,
}

#[derive(Serialize)]
struct Fault {
    code: &'static str,
}

#[derive(Serialize)]
struct Body<'a> {
    kind: &'static str,
    code: &'static str,
    message: &'a str,
    outcome: &'static str,
    retryable: bool,
    request_id: u32,
    fault: Fault,
}

impl Refusal {
    /// Refused before anything ran; the same request is refused again.
    pub(in crate::engine::server::jack) fn not_run(
        code: WireFaultCode,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            outcome: Outcome::NotApplied,
            retryable: false,
            has_run: false,
            max_bytes: MAX_REFUSAL_BYTES,
        }
    }

    /// Refused before anything ran; the same request may pass later.
    pub(in crate::engine::server::jack) fn not_now(
        code: WireFaultCode,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            retryable: true,
            ..Self::not_run(code, message)
        }
    }

    /// The request was given to the handler, and its reply is not shown.
    pub(in crate::engine::server::jack) fn not_shown(
        code: WireFaultCode,
        message: impl Into<Cow<'static, str>>,
        outcome: Outcome,
    ) -> Self {
        Self {
            outcome,
            has_run: true,
            ..Self::not_run(code, message)
        }
    }

    /// The named form refused the text of the request.
    pub(in crate::engine::server::jack) fn of_text(error: &NamedError) -> Self {
        let code = match error.kind {
            NamedErrorKind::Limit => WireFaultCode::Validation,
            // The field names were resolved before, so a repository is missing.
            NamedErrorKind::Name => WireFaultCode::UnknownRepo,
            NamedErrorKind::Internal => WireFaultCode::Internal,
            _ => WireFaultCode::InvalidRequest,
        };
        Self::not_run(code, error.to_string())
    }

    /// The field names of a request were refused with `code`, so it was not run.
    pub(in crate::engine::server::jack) fn unregistered(code: WireFaultCode) -> Self {
        Self {
            retryable: passes_later(code),
            ..Self::not_run(
                code,
                "the field names the request brings could not be registered, so it was not run",
            )
        }
    }

    /// The same with room for up to `max_bytes`, which the reply limit allows.
    pub(in crate::engine::server::jack) fn up_to(self, max_bytes: usize) -> Self {
        Self { max_bytes, ..self }
    }

    /// Bytes of a message, with its escapes, that fit into a refusal of
    /// `max_bytes`.
    pub(in crate::engine::server::jack) const fn message_bytes(max_bytes: usize) -> usize {
        max_bytes.saturating_sub(FRAME_BYTES)
    }

    /// Whether the handler was given the request.
    pub(in crate::engine::server::jack) fn has_run(&self) -> bool {
        self.has_run
    }

    pub(in crate::engine::server::jack) fn into_json(self, request_id: u32) -> Vec<u8> {
        let message = clip(&self.message, Self::message_bytes(self.max_bytes));
        let json = self.json(message, request_id);
        if json.len() <= self.max_bytes {
            return json;
        }
        self.json(TOO_LONG, request_id)
    }

    fn json(&self, message: &str, request_id: u32) -> Vec<u8> {
        let code = self.code.label();
        let body = Body {
            kind: "error",
            code,
            message,
            outcome: self.outcome.as_str(),
            retryable: self.retryable,
            request_id,
            fault: Fault { code },
        };
        // Strings, numbers and booleans always have a JSON form.
        serde_json::to_vec(&body).unwrap_or_default()
    }
}

impl From<SessionRefusal> for Refusal {
    fn from(refusal: SessionRefusal) -> Self {
        match refusal {
            SessionRefusal::NotAdmitted => Self::not_run(
                WireFaultCode::AccessDenied,
                "the account or its key was revoked",
            ),
            SessionRefusal::SessionLimit => Self::not_now(
                WireFaultCode::ServerBusy,
                "all sessions of this account are in use: end one with `logout` or \
                 `kick_sessions`, or wait until one is idle",
            ),
            SessionRefusal::TooManyRequests => Self::not_now(
                WireFaultCode::ServerBusy,
                "this key runs as many requests as it may; wait for one of them",
            ),
            SessionRefusal::RateLimited => Self::not_now(
                WireFaultCode::ServerBusy,
                "this key sends requests faster than it may; wait a second",
            ),
            SessionRefusal::KeyOpeningRateLimited => Self::not_now(
                WireFaultCode::ServerBusy,
                "this key reached its limit of 2 openings per second; wait a second",
            ),
            SessionRefusal::SubnetRateLimited => Self::not_now(
                WireFaultCode::ServerBusy,
                "this network reached its limit of 50 openings per second; wait a second",
            ),
            SessionRefusal::Unavailable => Self::not_now(
                WireFaultCode::Internal,
                "the server could not open a session",
            ),
        }
    }
}

/// The named refusal of a request the server never got. Its code alone may leave
/// open whether something ran before it; here nothing did.
pub(in crate::engine::server::jack) fn not_applied(named: Vec<u8>) -> Vec<u8> {
    let Ok(Value::Object(mut reply)) = serde_json::from_slice(&named) else {
        return named;
    };
    reply.insert("outcome".to_owned(), Outcome::NotApplied.as_str().into());
    serde_json::to_vec(&reply).unwrap_or(named)
}

/// Bytes of `text` in JSON, without its quotes.
pub(in crate::engine::server::jack) fn escaped_len(text: &str) -> usize {
    serde_json::to_string(text).map_or(usize::MAX, |json| json.len() - 2)
}

fn clip(message: &str, max_bytes: usize) -> &str {
    let mut end = message.len().min(max_bytes);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    &message[..end]
}
