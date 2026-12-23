//! Network-edge protections: TLS material, the response byte budget and the
//! canonical-authority helper for the browser session listener.

/// Shared response-byte budget and reservations.
pub mod byte_budget;
/// Canonical authority parsing retained for the browser session WSS listener.
pub mod http_ws;
pub mod tls;
