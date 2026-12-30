//! Configuration, per-host admission and nonce store regressions.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use mcp_jack::server::nonce::{NonceAdmissionError, NonceDecision};
use tokio::sync::Semaphore;

use crate::admission::{AddressAdmission, AddressRefusal};
use crate::{BoundedNonceAdmission, JackConfigError, JackEncryption, JackLimits, JackServerConfig};

fn config() -> JackServerConfig {
    JackServerConfig::new(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        "aud",
        JackEncryption::Required,
    )
    .unwrap()
}

/// The answer to the default limits with one change.
fn with_change(change: impl FnOnce(&mut JackLimits)) -> Result<(), JackConfigError> {
    let mut limits = JackLimits::default();
    change(&mut limits);
    config().with_limits(limits).map(|_| ())
}

fn host(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(192, 0, 2, last))
}

#[test]
fn optional_encryption_rejects_public_addresses_and_accepts_loopback() {
    let optional = |ip| {
        JackServerConfig::new(
            SocketAddr::new(IpAddr::V4(ip), 8080),
            "aud",
            JackEncryption::Optional,
        )
    };
    assert!(matches!(
        optional(Ipv4Addr::UNSPECIFIED),
        Err(JackConfigError::OptionalEncryptionRequiresLoopback)
    ));
    assert!(optional(Ipv4Addr::LOCALHOST).is_ok());
}

#[test]
fn empty_and_control_character_audiences_are_rejected() {
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    for audience in ["", "bad\naud"] {
        assert!(matches!(
            JackServerConfig::new(address, audience, JackEncryption::Required),
            Err(JackConfigError::InvalidAudience)
        ));
    }
}

#[test]
fn head_and_reply_limits_have_a_lower_bound() {
    assert_eq!(
        with_change(|limits| limits.max_head_bytes = 8191),
        Err(JackConfigError::HeadTooSmall)
    );
    assert_eq!(with_change(|limits| limits.max_head_bytes = 8192), Ok(()));
    assert_eq!(
        with_change(|limits| limits.max_response_bytes = 1023),
        Err(JackConfigError::ReplyTooSmall)
    );
    assert_eq!(
        with_change(|limits| limits.max_response_bytes = 1024),
        Ok(())
    );
}

#[test]
fn zero_and_oversized_counts_are_refused_by_name() {
    let counts: [fn(&mut JackLimits) -> &mut usize; 9] = [
        |limits| &mut limits.max_headers,
        |limits| &mut limits.max_body_bytes,
        |limits| &mut limits.max_buffered_bytes,
        |limits| &mut limits.max_connections,
        |limits| &mut limits.max_requests,
        |limits| &mut limits.max_per_address,
        |limits| &mut limits.max_requests_per_address,
        |limits| &mut limits.max_nonces_per_key,
        |limits| &mut limits.max_nonces_total,
    ];
    for (index, count) in counts.into_iter().enumerate() {
        assert_eq!(
            with_change(|limits| *count(limits) = 0),
            Err(JackConfigError::ZeroLimit),
            "count {index}"
        );
        assert_eq!(
            with_change(|limits| *count(limits) = Semaphore::MAX_PERMITS + 1),
            Err(JackConfigError::CountLimitTooLarge),
            "count {index}"
        );
    }
    assert_eq!(
        with_change(|limits| limits.max_connections = Semaphore::MAX_PERMITS),
        Ok(())
    );
}

#[test]
fn zero_and_overlong_durations_are_refused_by_name() {
    let durations: [fn(&mut JackLimits) -> &mut Duration; 6] = [
        |limits| &mut limits.head_timeout,
        |limits| &mut limits.body_timeout,
        |limits| &mut limits.dispatch_timeout,
        |limits| &mut limits.write_timeout,
        |limits| &mut limits.connection_drain_timeout,
        |limits| &mut limits.per_address_window,
    ];
    let day = Duration::from_secs(24 * 60 * 60);
    for (index, duration) in durations.into_iter().enumerate() {
        assert_eq!(
            with_change(|limits| *duration(limits) = Duration::ZERO),
            Err(JackConfigError::ZeroTimeout),
            "duration {index}"
        );
        assert_eq!(
            with_change(|limits| *duration(limits) = day + Duration::from_nanos(1)),
            Err(JackConfigError::DurationTooLong),
            "duration {index}"
        );
        assert_eq!(
            with_change(|limits| *duration(limits) = day),
            Ok(()),
            "duration {index}"
        );
    }
}

#[test]
fn body_budget_defaults_to_64_mib_and_holds_at_least_one_body() {
    assert_eq!(JackLimits::default().max_buffered_bytes, 64 * 1024 * 1024);
    let body = JackLimits::default().max_body_bytes;
    assert_eq!(
        with_change(|limits| limits.max_buffered_bytes = body - 1),
        Err(JackConfigError::BufferTooSmall)
    );
    assert_eq!(
        with_change(|limits| limits.max_buffered_bytes = body),
        Ok(())
    );
    // Only where `usize` can hold more than one charge can.
    if let Ok(too_large) = usize::try_from(u64::from(u32::MAX) + 1) {
        assert_eq!(
            with_change(|limits| {
                limits.max_body_bytes = too_large;
                limits.max_buffered_bytes = too_large;
            }),
            Err(JackConfigError::BodyLimitTooLarge)
        );
        assert_eq!(
            with_change(|limits| limits.max_buffered_bytes = too_large),
            Ok(())
        );
    }
}

/// The rule of `host_of` in `shamir-connect/src/server/limits/lockout.rs`.
#[test]
fn hosts_are_counted_by_the_rule_of_the_shamir_connect_lockout() {
    let same_host = [
        ("2001:db8:1:2::1", "2001:db8:1:2:ffff:ffff:ffff:ffff"),
        ("192.0.2.1", "::ffff:192.0.2.1"),
    ];
    for (first, second) in same_host {
        let admission = Arc::new(AddressAdmission::with_limits(1, 9, Duration::from_secs(30)));
        let token = admission.admit(first.parse().unwrap()).unwrap();
        assert!(
            matches!(
                admission.admit(second.parse().unwrap()),
                Err(AddressRefusal::Active)
            ),
            "{second}"
        );
        drop(token);
        assert!(admission.admit(second.parse().unwrap()).is_ok(), "{second}");
    }
    let other_host = [
        ("2001:db8:1:2::1", "2001:db8:1:3::1"),
        ("192.0.2.1", "192.0.2.2"),
    ];
    for (first, second) in other_host {
        let admission = Arc::new(AddressAdmission::with_limits(1, 9, Duration::from_secs(30)));
        let _token = admission.admit(first.parse().unwrap()).unwrap();
        assert!(admission.admit(second.parse().unwrap()).is_ok(), "{second}");
    }
}

#[test]
fn active_and_rate_limits_are_distinct_and_refill_in_a_later_window() {
    let admission = AddressAdmission::with_limits(1, 2, Duration::from_secs(30));
    assert_eq!(admission.reserve(host(1), 5), Ok(()));
    assert_eq!(admission.reserve(host(1), 5), Err(AddressRefusal::Active));
    admission.release(host(1), 5);
    assert_eq!(admission.reserve(host(1), 5), Ok(()));
    admission.release(host(1), 5);
    assert_eq!(admission.reserve(host(1), 5), Err(AddressRefusal::Rate));
    // A clock read before the change of the window counts in the newer one.
    assert_eq!(admission.reserve(host(1), 6), Ok(()));
    admission.release(host(1), 6);
    assert_eq!(admission.reserve(host(1), 5), Ok(()));
    admission.release(host(1), 6);
    assert_eq!(admission.reserve(host(1), 6), Err(AddressRefusal::Rate));
}

#[test]
fn window_numbers_do_not_saturate_at_32_bits() {
    assert_eq!(
        AddressAdmission::window_number_at(
            Duration::from_secs(u64::from(u32::MAX) + 1),
            Duration::from_secs(1),
        ),
        u64::from(u32::MAX) + 1
    );
}

#[test]
fn a_new_window_forgets_idle_hosts_and_keeps_active_ones() {
    let admission = AddressAdmission::with_limits(2, 9, Duration::from_secs(30));
    admission.reserve(host(1), 1).unwrap();
    admission.release(host(1), 1);
    admission.reserve(host(2), 1).unwrap();
    // The window of the idle host still runs, so its requests stay counted.
    assert!(admission.tracks(host(1)));

    admission.reserve(host(3), 2).unwrap();
    assert!(!admission.tracks(host(1)));
    assert!(admission.tracks(host(2)));

    // A connection that outlived its window leaves nothing behind.
    admission.release(host(2), 2);
    assert!(!admission.tracks(host(2)));
}

/// Two tokens dropped at once left a zero counter behind when each saw the other's reference.
#[test]
fn simultaneous_token_drops_leave_no_host_behind() {
    let admission = AddressAdmission::with_limits(2, usize::MAX, Duration::from_secs(30));
    for window in 1..500 {
        admission.reserve(host(1), window).unwrap();
        admission.reserve(host(1), window).unwrap();
        let barrier = Barrier::new(2);
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    admission.release(host(1), window);
                });
            }
        });
        admission.reserve(host(2), window + 1).unwrap();
        assert!(!admission.tracks(host(1)), "window {window}");
        admission.release(host(2), window + 1);
    }
}

#[test]
fn concurrent_admissions_never_pass_the_active_limit() {
    let admission = AddressAdmission::with_limits(3, usize::MAX, Duration::from_secs(30));
    let barrier = Barrier::new(8);
    let admitted: usize = thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    usize::from(admission.reserve(host(1), 1).is_ok())
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .sum()
    });
    assert_eq!(admitted, 3);
}

#[test]
fn bounded_nonces_enforce_per_key_and_total_capacity_with_replay_priority() {
    let nonces = BoundedNonceAdmission::new(2, 1).unwrap();
    assert_eq!(
        nonces.decide("alice", "one", 10, 20),
        Ok(NonceDecision::Recorded)
    );
    assert_eq!(
        nonces.decide("alice", "one", 10, 20),
        Ok(NonceDecision::Replay)
    );
    assert_eq!(
        nonces.decide("alice", "two", 10, 20),
        Err(NonceAdmissionError::Unavailable)
    );
    assert_eq!(
        nonces.decide("bob", "one", 10, 20),
        Ok(NonceDecision::Recorded)
    );
    assert_eq!(
        nonces.decide("alice", "one", 10, 20),
        Ok(NonceDecision::Replay)
    );
    assert_eq!(
        nonces.decide("carol", "one", 10, 20),
        Err(NonceAdmissionError::Unavailable)
    );
    assert_eq!(nonces.purge(20), 2);
    assert_eq!(
        nonces.decide("carol", "one", 21, 30),
        Ok(NonceDecision::Recorded)
    );
    assert_eq!(nonces.purge(31), 0);
    assert_eq!(nonces.retained(), 0);
}

#[test]
fn a_late_copy_is_not_recorded_again_after_the_purge() {
    let nonces = BoundedNonceAdmission::new(4, 2).unwrap();
    assert_eq!(
        nonces.decide("alice", "copy", 100, 110),
        Ok(NonceDecision::Recorded)
    );
    // The last valid second is still remembered.
    assert_eq!(nonces.purge(110), 1);
    assert_eq!(
        nonces.decide("alice", "copy", 109, 110),
        Ok(NonceDecision::Replay)
    );
    // The copy read its clock in second 109 and arrives after the purge of second 111.
    assert_eq!(nonces.purge(111), 0);
    assert_eq!(
        nonces.decide("alice", "copy", 109, 110),
        Err(NonceAdmissionError::Unavailable)
    );
    assert_eq!(nonces.retained(), 0);
    // A signature that is still valid at the purge time is new.
    assert_eq!(
        nonces.decide("alice", "fresh", 109, 111),
        Ok(NonceDecision::Recorded)
    );
    // The purge that another request causes counts as well.
    assert_eq!(
        nonces.decide("bob", "later", 120, 150),
        Ok(NonceDecision::Recorded)
    );
    assert_eq!(
        nonces.decide("alice", "fresh", 109, 111),
        Err(NonceAdmissionError::Unavailable)
    );
}

#[test]
fn an_expired_nonce_gives_its_slots_back() {
    let nonces = BoundedNonceAdmission::new(1, 1).unwrap();
    for start in [0, 100, 200] {
        assert_eq!(
            nonces.decide("alice", "one", start, start + 10),
            Ok(NonceDecision::Recorded)
        );
        // Refused by the total: it must not leave a counter that takes a slot later.
        assert_eq!(
            nonces.decide("bob", "one", start, start + 10),
            Err(NonceAdmissionError::Unavailable)
        );
        assert_eq!(nonces.purge(start + 11), 0);
        assert_eq!(
            nonces.decide("bob", "one", start + 11, start + 20),
            Ok(NonceDecision::Recorded)
        );
    }
}

/// Admissions and purges race; no slot of the key or of the total may be lost or counted twice.
#[test]
fn concurrent_purges_lose_no_count() {
    const PER_KEY: usize = 8;
    let nonces = BoundedNonceAdmission::new(4 * PER_KEY, PER_KEY).unwrap();
    let barrier = Barrier::new(4);
    thread::scope(|scope| {
        for worker in 0..4 {
            let (nonces, barrier) = (&nonces, &barrier);
            scope.spawn(move || {
                barrier.wait();
                for now in 0..500_i64 {
                    let _ = nonces.decide("alice", &format!("{worker}-{now}"), now, now + 1);
                }
            });
        }
    });
    assert_eq!(nonces.purge(1_000), 0);
    for nonce in 0..PER_KEY {
        assert_eq!(
            nonces.decide("alice", &nonce.to_string(), 1_000, 1_030),
            Ok(NonceDecision::Recorded)
        );
    }
    assert_eq!(
        nonces.decide("alice", "over", 1_000, 1_030),
        Err(NonceAdmissionError::Unavailable)
    );
    assert_eq!(nonces.retained(), PER_KEY);
}
