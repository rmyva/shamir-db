//! Fixed REST route table (`ping` and `request`).

use shamir_connect::server::rest_nonce::layout::{REST_PING_PATH, REST_REQUEST_PATH};

/// One of the two fixed REST routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Unauthenticated liveness endpoint (`GET`).
    Ping,
    /// Session-authenticated stateless request endpoint (`POST`).
    Request,
}

/// Route resolution failure reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RouteError {
    /// The request target was not a well-formed path.
    #[error("malformed request target")]
    MalformedTarget,
    /// The target does not match any REST route.
    #[error("unknown REST route")]
    NotFound,
    /// The target exists but the method is not allowed.
    #[error("method not allowed")]
    MethodNotAllowed {
        /// The single allowed HTTP method for the target.
        allow: &'static str,
    },
}

/// Resolve `method` + `target` against the fixed REST route table.
pub fn resolve_route(method: &str, target: &str) -> Result<Route, RouteError> {
    if !is_well_formed_target(target) {
        return Err(RouteError::MalformedTarget);
    }
    match target {
        REST_PING_PATH if method == "GET" => Ok(Route::Ping),
        REST_PING_PATH => Err(RouteError::MethodNotAllowed { allow: "GET" }),
        REST_REQUEST_PATH if method == "POST" => Ok(Route::Request),
        REST_REQUEST_PATH => Err(RouteError::MethodNotAllowed { allow: "POST" }),
        _ => Err(RouteError::NotFound),
    }
}

/// Well-formed targets start with `/`, contain no `?`, `#` or `%`, and use
/// only printable ASCII bytes.
fn is_well_formed_target(target: &str) -> bool {
    target.starts_with('/')
        && !target.bytes().any(|b| matches!(b, b'?' | b'#' | b'%'))
        && target.bytes().all(|b| (0x21..=0x7e).contains(&b))
}
