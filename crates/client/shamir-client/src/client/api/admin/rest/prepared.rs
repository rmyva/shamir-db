//! A signed REST request, ready to be carried over HTTPS.

use std::time::Duration;

use crate::receipts::Refusal;
use crate::LostOutcome;

/// One signed `POST /shamir/v1/request`. Its nonce works once, for at most
/// 30 seconds, and the proof covers method, path, body and the other headers:
/// send it unchanged to the session's authority.
#[derive(Clone)]
pub struct RestPreparedRequest {
    /// HTTP method.
    pub method: String,
    /// Request path.
    pub path: String,
    /// Headers beyond `Host`, `Content-Length` and `Connection`. They carry
    /// the session handle: do not log them.
    pub headers: Vec<(&'static str, String)>,
    /// Numeric wire bytes of the request.
    pub body: Vec<u8>,
    /// Deadline of the exchange, decided from the request.
    pub(super) deadline: Option<Duration>,
    /// What a lost reply of the request can leave on the server.
    pub(super) outcome: LostOutcome,
    /// The same for a database error of the reply.
    pub(super) refusal: Refusal,
}

impl core::fmt::Debug for RestPreparedRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RestPreparedRequest")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("headers", &"<REDACTED>")
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl RestPreparedRequest {
    /// The HTTP/1.1 message for `authority`.
    pub(super) fn to_http(&self, authority: &str) -> Vec<u8> {
        let mut head = format!(
            "{} {} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\
             Content-Length: {}\r\n",
            self.method,
            self.path,
            self.body.len()
        );
        for (name, value) in &self.headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        let mut message = head.into_bytes();
        message.extend_from_slice(&self.body);
        message
    }
}
