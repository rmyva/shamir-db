//! Configuration and bounded-admission regressions.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use crate::{BoundedNonceAdmission, JackConfigError, JackEncryption, JackLimits, JackServerConfig};
use mcp_jack::server::nonce::{NonceAdmissionError, NonceDecision};

fn config() -> JackServerConfig {
    JackServerConfig::new(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        "aud",
        JackEncryption::Required,
    )
    .unwrap()
}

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
fn limits_default_buffer_and_named_validation_errors() {
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    assert!(matches!(
        JackServerConfig::new(address, "", JackEncryption::Required),
        Err(JackConfigError::InvalidAudience)
    ));
    assert!(matches!(
        JackServerConfig::new(address, "bad\naud", JackEncryption::Required),
        Err(JackConfigError::InvalidAudience)
    ));
    let config = config();
    assert_eq!(config.limits().max_buffered_bytes, 64 * 1024 * 1024);

    macro_rules! rejects {
        ($limits:expr, $error:pat) => {
            assert!(matches!(config.clone().with_limits($limits), Err($error)));
        };
    }

    rejects!(
        JackLimits {
            max_buffered_bytes: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );
    rejects!(
        JackLimits {
            max_body_bytes: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );
    rejects!(
        JackLimits {
            max_buffered_bytes: 15 * 1024 * 1024,
            ..Default::default()
        },
        JackConfigError::BufferTooSmall
    );

    let permit_limit = tokio::sync::Semaphore::MAX_PERMITS as usize;
    rejects!(
        JackLimits {
            max_headers: permit_limit + 1,
            ..Default::default()
        },
        JackConfigError::CountLimitTooLarge
    );
    rejects!(
        JackLimits {
            max_buffered_bytes: permit_limit + 1,
            ..Default::default()
        },
        JackConfigError::CountLimitTooLarge
    );
    rejects!(
        JackLimits {
            max_connections: permit_limit + 1,
            ..Default::default()
        },
        JackConfigError::CountLimitTooLarge
    );
    rejects!(
        JackLimits {
            max_requests: permit_limit + 1,
            ..Default::default()
        },
        JackConfigError::CountLimitTooLarge
    );
    rejects!(
        JackLimits {
            max_per_address: permit_limit + 1,
            ..Default::default()
        },
        JackConfigError::CountLimitTooLarge
    );
    rejects!(
        JackLimits {
            max_requests_per_address: permit_limit + 1,
            ..Default::default()
        },
        JackConfigError::CountLimitTooLarge
    );
    rejects!(
        JackLimits {
            max_nonces_per_key: permit_limit + 1,
            ..Default::default()
        },
        JackConfigError::CountLimitTooLarge
    );
    rejects!(
        JackLimits {
            max_nonces_total: permit_limit + 1,
            ..Default::default()
        },
        JackConfigError::CountLimitTooLarge
    );

    rejects!(
        JackLimits {
            max_headers: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );
    rejects!(
        JackLimits {
            max_connections: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );
    rejects!(
        JackLimits {
            max_requests: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );
    rejects!(
        JackLimits {
            max_per_address: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );
    rejects!(
        JackLimits {
            max_requests_per_address: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );
    rejects!(
        JackLimits {
            max_nonces_per_key: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );
    rejects!(
        JackLimits {
            max_nonces_total: 0,
            ..Default::default()
        },
        JackConfigError::ZeroLimit
    );

    rejects!(
        JackLimits {
            head_timeout: Duration::ZERO,
            ..Default::default()
        },
        JackConfigError::ZeroTimeout
    );
    rejects!(
        JackLimits {
            body_timeout: Duration::ZERO,
            ..Default::default()
        },
        JackConfigError::ZeroTimeout
    );
    rejects!(
        JackLimits {
            dispatch_timeout: Duration::ZERO,
            ..Default::default()
        },
        JackConfigError::ZeroTimeout
    );
    rejects!(
        JackLimits {
            write_timeout: Duration::ZERO,
            ..Default::default()
        },
        JackConfigError::ZeroTimeout
    );
    rejects!(
        JackLimits {
            connection_drain_timeout: Duration::ZERO,
            ..Default::default()
        },
        JackConfigError::ZeroTimeout
    );
    rejects!(
        JackLimits {
            per_address_window: Duration::ZERO,
            ..Default::default()
        },
        JackConfigError::ZeroTimeout
    );

    let too_long = Duration::from_secs(86_401);
    rejects!(
        JackLimits {
            head_timeout: too_long,
            ..Default::default()
        },
        JackConfigError::DurationTooLong
    );
    rejects!(
        JackLimits {
            body_timeout: too_long,
            ..Default::default()
        },
        JackConfigError::DurationTooLong
    );
    rejects!(
        JackLimits {
            dispatch_timeout: too_long,
            ..Default::default()
        },
        JackConfigError::DurationTooLong
    );
    rejects!(
        JackLimits {
            write_timeout: too_long,
            ..Default::default()
        },
        JackConfigError::DurationTooLong
    );
    rejects!(
        JackLimits {
            connection_drain_timeout: too_long,
            ..Default::default()
        },
        JackConfigError::DurationTooLong
    );
    rejects!(
        JackLimits {
            per_address_window: too_long,
            ..Default::default()
        },
        JackConfigError::DurationTooLong
    );
    rejects!(
        JackLimits {
            max_head_bytes: 8191,
            ..Default::default()
        },
        JackConfigError::HeadTooSmall
    );
    rejects!(
        JackLimits {
            max_response_bytes: 1023,
            ..Default::default()
        },
        JackConfigError::ReplyTooSmall
    );

    let over_u32 = (u32::MAX as usize).checked_add(1);
    if let Some(over_u32) = over_u32 {
        rejects!(
            JackLimits {
                max_body_bytes: over_u32,
                max_buffered_bytes: over_u32,
                ..Default::default()
            },
            JackConfigError::ByteLimitTooLarge
        );
    }
    assert!(config
        .with_limits(JackLimits {
            per_address_window: Duration::from_secs(86_400),
            ..Default::default()
        })
        .is_ok());
}

#[test]
fn address_limits_use_lockout_host_keys_and_u128_windows() {
    let admission = Arc::new(crate::admission::AddressAdmission::with_limits(
        1,
        1,
        Duration::from_secs(30),
    ));
    let peer = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mapped_loopback = IpAddr::V6(Ipv4Addr::LOCALHOST.to_ipv6_mapped());
    let first = admission.admit(peer).unwrap();
    assert!(matches!(
        admission.admit(mapped_loopback),
        Err(crate::admission::AddressRefusal::Active)
    ));
    drop(first);
    assert!(matches!(
        admission.admit(peer),
        Err(crate::admission::AddressRefusal::Rate)
    ));

    let canonical = Arc::new(crate::admission::AddressAdmission::with_limits(
        4,
        1,
        Duration::from_secs(60),
    ));
    let v6_a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
    let v6_b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
    assert!(canonical.admit(v6_a).is_ok());
    assert!(matches!(
        canonical.admit(v6_b),
        Err(crate::admission::AddressRefusal::Rate)
    ));
    let mapped = IpAddr::V6(Ipv4Addr::new(192, 0, 2, 1).to_ipv6_mapped());
    let v4 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    assert!(canonical.admit(mapped).is_ok());
    assert!(matches!(
        canonical.admit(v4),
        Err(crate::admission::AddressRefusal::Rate)
    ));
    assert!(canonical
        .admit(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2)))
        .is_ok());
    drop(canonical);

    let window_peer = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 8));
    assert!(admission.reserve_request(window_peer, 4));
    assert!(admission.reserve_request(window_peer, 5));
    assert!(!admission.reserve_request(window_peer, 4));
    assert_eq!(
        crate::admission::AddressAdmission::window_index_for(
            Duration::from_secs(u32::MAX as u64 + 1),
            Duration::from_secs(1),
        ),
        u32::MAX as u128 + 1
    );
}

#[test]
fn simultaneous_address_token_drops_remove_idle_counters() {
    let admission = Arc::new(crate::admission::AddressAdmission::with_limits(
        2,
        4,
        Duration::from_secs(30),
    ));
    let address = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 3));
    let first = admission.admit(address).unwrap();
    let second = admission.admit(address).unwrap();
    let barrier = Arc::new(Barrier::new(3));
    let first_thread = {
        let barrier = Arc::clone(&barrier);
        std::thread::spawn(move || {
            barrier.wait();
            drop(first);
        })
    };
    let second_thread = {
        let barrier = Arc::clone(&barrier);
        std::thread::spawn(move || {
            barrier.wait();
            drop(second);
        })
    };
    barrier.wait();
    first_thread.join().unwrap();
    second_thread.join().unwrap();
    assert!(!admission.has_active_counter(address));
}

#[test]
fn bounded_nonces_enforce_capacity_and_replay_priority() {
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

#[test]
fn purged_nonce_cannot_be_recreated_by_a_late_signature_copy() {
    let nonces = BoundedNonceAdmission::new(4, 2).unwrap();
    assert!(matches!(
        nonces.decide("alice", "copy", 100, 110),
        Ok(NonceDecision::Recorded)
    ));
    let prior_until = nonces
        .entries
        .read_sync(&("alice".to_owned(), "copy".to_owned()), |_, until| *until);
    assert_eq!(prior_until, Some(110));
    assert!(matches!(
        nonces.decide("alice", "copy", 150, 190),
        Err(NonceAdmissionError::Unavailable)
    ));
    assert_eq!(nonces.retained(), 0);
    assert!(matches!(
        nonces.decide("alice", "at-boundary", 150, 200),
        Ok(NonceDecision::Recorded)
    ));
}

#[test]
fn reply_limit_below_fixed_replies_is_refused() {
    assert!(matches!(
        config().with_limits(JackLimits {
            max_response_bytes: 1023,
            ..JackLimits::default()
        }),
        Err(JackConfigError::ReplyTooSmall)
    ));
    assert!(config()
        .with_limits(JackLimits {
            max_response_bytes: 1024,
            ..JackLimits::default()
        })
        .is_ok());
}
