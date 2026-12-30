//! Configuration and bounded-admission regressions.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use crate::{BoundedNonceAdmission, JackConfigError, JackEncryption, JackLimits, JackServerConfig};
use mcp_jack::server::nonce::{NonceAdmissionError, NonceDecision};

#[test]
fn optional_encryption_rejects_public_addresses_and_accepts_loopback() {
    assert!(JackServerConfig::new(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8080),
        "aud",
        JackEncryption::Optional
    )
    .is_err());
    assert!(JackServerConfig::new(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080),
        "aud",
        JackEncryption::Optional
    )
    .is_ok());
}

#[test]
fn invalid_audience_and_zero_limits_are_rejected() {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    assert!(JackServerConfig::new(addr, "", JackEncryption::Required).is_err());
    assert!(JackServerConfig::new(addr, "bad\naud", JackEncryption::Required).is_err());
    let config = JackServerConfig::new(addr, "aud", JackEncryption::Required).unwrap();
    let limits = crate::JackLimits {
        max_requests: 0,
        ..Default::default()
    };
    assert!(config.clone().with_limits(limits).is_err());
    let limits = crate::JackLimits {
        max_requests_per_address: 0,
        ..Default::default()
    };
    assert!(config.clone().with_limits(limits).is_err());
    let limits = crate::JackLimits {
        per_address_window: Duration::ZERO,
        ..Default::default()
    };
    assert!(config.with_limits(limits).is_err());
}

#[test]
fn request_head_limit_is_8192_bytes() {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let config = JackServerConfig::new(addr, "aud", JackEncryption::Required).unwrap();
    assert!(config
        .clone()
        .with_limits(crate::JackLimits {
            max_head_bytes: 8191,
            ..Default::default()
        })
        .is_err());
    assert!(config
        .with_limits(crate::JackLimits {
            max_head_bytes: 8192,
            ..Default::default()
        })
        .is_ok());
}

#[test]
fn address_active_and_rate_limits_are_distinct_and_window_does_not_roll_over() {
    let admission = Arc::new(crate::admission::AddressAdmission::with_limits(
        1,
        1,
        Duration::from_secs(30),
    ));
    let peer = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let first = admission.admit(peer).unwrap();
    assert!(matches!(
        admission.admit(peer),
        Err(crate::admission::AddressRefusal::Active)
    ));
    drop(first);
    assert!(matches!(
        admission.admit(peer),
        Err(crate::admission::AddressRefusal::Rate)
    ));

    assert!(admission.reserve_request(peer, 8191));
    assert!(!admission.reserve_request(peer, 8191));
    assert!(admission.reserve_request(peer, 8192));
    assert!(!admission.reserve_request(peer, 8192));
    assert!(admission.reserve_request(peer, u32::MAX as u128));
    assert!(!admission.reserve_request(peer, u32::MAX as u128));
    assert!(admission.reserve_request(peer, u32::MAX as u128 + 1));
    assert!(!admission.reserve_request(peer, u32::MAX as u128 + 1));
    assert_eq!(
        crate::admission::AddressAdmission::window_index_for(
            Duration::from_secs(u32::MAX as u64 + 1),
            Duration::from_secs(1),
        ),
        u32::MAX as u128 + 1
    );
}

#[test]
fn bounded_nonces_enforce_per_key_and_total_capacity_with_replay_priority() {
    let nonces = BoundedNonceAdmission::new(2, 1).unwrap();
    assert!(matches!(
        nonces.decide("alice", "one", 10, 20),
        Ok(NonceDecision::Recorded)
    ));
    assert!(matches!(
        nonces.decide("alice", "one", 10, 20),
        Ok(NonceDecision::Replay)
    ));
    assert!(matches!(
        nonces.decide("alice", "two", 10, 20),
        Err(NonceAdmissionError::Unavailable)
    ));
    assert!(matches!(
        nonces.decide("bob", "one", 10, 20),
        Ok(NonceDecision::Recorded)
    ));
    assert!(matches!(
        nonces.decide("alice", "one", 10, 20),
        Ok(NonceDecision::Replay)
    ));
    assert!(matches!(
        nonces.decide("carol", "one", 10, 20),
        Err(NonceAdmissionError::Unavailable)
    ));
    assert_eq!(nonces.purge(20), 2);
    assert!(matches!(
        nonces.decide("carol", "one", 21, 30),
        Ok(NonceDecision::Recorded)
    ));
    assert_eq!(nonces.purge(31), 0);
    assert_eq!(nonces.retained(), 0);
}

/// Fixed replies and errors must always fit.
#[test]
fn reply_limit_below_the_fixed_replies_is_refused() {
    let config = || {
        JackServerConfig::new(
            "127.0.0.1:0".parse().unwrap(),
            "audience",
            JackEncryption::Required,
        )
        .unwrap()
    };
    let mut limits = JackLimits {
        max_response_bytes: 1023,
        ..JackLimits::default()
    };
    assert!(matches!(
        config().with_limits(limits),
        Err(JackConfigError::ReplyTooSmall)
    ));
    limits.max_response_bytes = 1024;
    assert!(config().with_limits(limits).is_ok());
}
