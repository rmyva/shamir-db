//! Shared hostile-input harness: real HeaderMap/LoginHead producers and oracles.
use std::net::SocketAddr;

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use shamir_transport_http::{LoginHead, PeerInfo};

use super::super::super::{HeadError, LoginHeadPolicy, Source};

pub const INVALID_CODE: &str = "invalid_request";
pub const INVALID_STATUS: u16 = 400;
pub const FORBIDDEN_STATUS: u16 = 403;
pub const AUTH_FORBIDDEN_CODE: &str = "authority_forbidden";
pub const ORIGIN_FORBIDDEN_CODE: &str = "origin_forbidden";

/// Test-only xorshift64 PRNG with fixed constants; fully deterministic.
pub struct Xorshift(u64);

impl Xorshift {
    /// Fixed seed, never derived from the OS.
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn byte(&mut self) -> u8 {
        (self.next_u64() >> 24) as u8
    }
}

/// Input as hex, at most 128 bytes, for failure messages.
pub fn hex_head(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(128)
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

/// Security-1 policy: no trust walk, any peer accepted after head validation.
pub fn sec1_policy(authorities: &[&str], origins: &[&str]) -> LoginHeadPolicy {
    LoginHeadPolicy::new(
        1,
        authorities.iter().map(|s| (*s).to_owned()).collect(),
        origins.iter().map(|s| (*s).to_owned()).collect(),
        Vec::new(),
        "127.0.0.1:443".parse().expect("loopback bind"),
    )
    .expect("policy constructs")
}

/// Security-2 policy with trusted CIDRs and a fixed example authority/origin.
pub fn sec2_policy(cidrs: &[&str]) -> LoginHeadPolicy {
    LoginHeadPolicy::new(
        2,
        vec!["example.test".to_owned()],
        vec!["https://ui.test".to_owned()],
        cidrs.iter().map(|s| (*s).to_owned()).collect(),
        "127.0.0.1:80".parse().expect("loopback bind"),
    )
    .expect("policy constructs")
}

/// PeerInfo through its real struct producer.
pub fn peer(addr: &str, forwarded: &[&[u8]]) -> PeerInfo {
    PeerInfo {
        addr: addr.parse::<SocketAddr>().expect("peer addr"),
        tls: false,
        forwarded_for: forwarded.iter().map(|b| b.to_vec()).collect(),
    }
}

/// Builds a HeaderMap through the real producer. Err means the producer
/// itself rejected the value: harness-level rejection, distinct from resolve.
pub fn try_headers(fields: &[(&str, &[u8])]) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (name, value) in fields {
        let name = HeaderName::from_bytes(name.as_bytes()).expect("static header name");
        let value = HeaderValue::from_bytes(value)
            .map_err(|e| format!("{name}: producer rejected value: {e}"))?;
        headers.append(name, value);
    }
    Ok(headers)
}

/// HeaderMap for seeds known to be producer-accepted.
pub fn headers(fields: &[(&str, &[u8])]) -> HeaderMap {
    try_headers(fields).expect("producer accepts seed")
}

/// Calls the real resolver on a real LoginHead view.
pub fn resolve(
    policy: &LoginHeadPolicy,
    headers: &HeaderMap,
    peer_info: &PeerInfo,
) -> Result<Source, HeadError> {
    let head = LoginHead::new(b"POST", b"/", headers);
    policy.resolve(&head, peer_info)
}

/// Asserts an exact typed refusal (status AND code, never just is_err).
pub fn assert_refusal(
    case: &str,
    input: &[u8],
    got: Result<Source, HeadError>,
    code: &str,
    status: u16,
) {
    let err = match got {
        Ok(source) => panic!(
            "expected refusal, got Ok({source:?}): case={case} input={}",
            hex_head(input)
        ),
        Err(err) => err,
    };
    assert!(
        err.code == code && err.status == status,
        "wrong refusal: case={case} input={} got={err:?} want={code}/{status}",
        hex_head(input)
    );
}
