//! Configuration, admission of hosts and keys, nonce store and body buffer regressions.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::task::{Context, Poll};
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use mcp_jack::encryption::SessionLimits;
use mcp_jack::server::nonce::{NonceAdmissionError, NonceDecision};
use tokio::sync::Semaphore;

use super::integration_support::{
    auth_line, expect_continue_head, required_limits, signed_request, wall_seconds, Dispatch,
    PipeServer, PATIENCE,
};
use crate::admission::{AddressAdmission, AddressRefusal, KeyAdmission};
use crate::server::collect_body;
use crate::{
    BoundedNonceAdmission, JackConfigError, JackEncryption, JackKey, JackLimits, JackReply,
    JackServerConfig,
};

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

fn hosts(max_active: usize, max_requests: usize) -> AddressAdmission {
    AddressAdmission::with_limits(max_active, max_requests, 10, Duration::from_secs(30))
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
fn replies_and_header_counts_have_an_upper_bound() {
    // The SDK client refuses a longer reply, although the request was executed.
    assert_eq!(
        with_change(|limits| limits.max_response_bytes = 1024 * 1024 + 1),
        Err(JackConfigError::ReplyTooLarge)
    );
    assert_eq!(
        with_change(|limits| limits.max_response_bytes = 1024 * 1024),
        Ok(())
    );
    assert_eq!(
        with_change(|limits| limits.max_headers = 1025),
        Err(JackConfigError::TooManyHeaders)
    );
    assert_eq!(with_change(|limits| limits.max_headers = 1024), Ok(()));
}

#[test]
fn zero_and_oversized_counts_are_refused_by_name() {
    let counts: [fn(&mut JackLimits) -> &mut usize; 13] = [
        |limits| &mut limits.max_headers,
        |limits| &mut limits.max_body_bytes,
        |limits| &mut limits.max_buffered_bytes,
        |limits| &mut limits.max_connections,
        |limits| &mut limits.max_requests,
        |limits| &mut limits.max_per_address,
        |limits| &mut limits.max_requests_per_address,
        |limits| &mut limits.max_nonces_per_key,
        |limits| &mut limits.max_nonces_total,
        |limits| &mut limits.max_sessions_per_user,
        |limits| &mut limits.max_sessions_total,
        |limits| limits.max_buffered_bytes_per_address.insert(1),
        |limits| limits.max_requests_per_key.insert(1),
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
fn body_limits_default_to_1_mib_and_hold_at_least_one_body() {
    let limits = JackLimits::default();
    let body = limits.max_body_bytes;
    assert_eq!(body, 1024 * 1024);
    assert_eq!(limits.max_buffered_bytes, 64 * body);
    assert_eq!(limits.buffered_bytes_per_address(), 16 * body);
    assert_eq!(
        with_change(|limits| limits.max_buffered_bytes = body - 1),
        Err(JackConfigError::BufferTooSmall)
    );
    assert_eq!(
        with_change(|limits| limits.max_buffered_bytes = body),
        Ok(())
    );
    assert_eq!(
        with_change(|limits| limits.max_buffered_bytes_per_address = Some(body - 1)),
        Err(JackConfigError::AddressShareTooSmall)
    );
    assert_eq!(
        with_change(|limits| limits.max_buffered_bytes_per_address = Some(body)),
        Ok(())
    );
}

#[test]
fn shares_follow_the_totals_unless_they_are_set() {
    let mut limits = JackLimits {
        max_body_bytes: 3000,
        max_buffered_bytes: 8000,
        max_requests: 3,
        ..JackLimits::default()
    };
    // Never less than one body and one request.
    assert_eq!(limits.buffered_bytes_per_address(), 3000);
    assert_eq!(limits.requests_per_key(), 1);
    limits.max_buffered_bytes = 40_000;
    limits.max_requests = 40;
    assert_eq!(limits.buffered_bytes_per_address(), 10_000);
    assert_eq!(limits.requests_per_key(), 10);
    limits.max_buffered_bytes_per_address = Some(5000);
    limits.max_requests_per_key = Some(2);
    assert_eq!(limits.buffered_bytes_per_address(), 5000);
    assert_eq!(limits.requests_per_key(), 2);
}

#[test]
fn session_limits_default_to_those_of_the_library() {
    let library = SessionLimits::default();
    let limits = JackLimits::default();
    assert_eq!(limits.max_sessions_per_user, library.per_key());
    assert_eq!(limits.max_sessions_total, library.total());
}

#[test]
fn debug_output_names_no_key_no_user_and_no_reply() {
    let key = JackKey {
        key_id: "secret-kid".to_owned(),
        public_key: [7; 32],
        user_name: "secret-user".to_owned(),
    };
    assert_eq!(format!("{key:?}"), "JackKey { .. }");
    let reply = JackReply {
        json: b"secret".to_vec(),
        receipt: None,
    };
    assert_eq!(format!("{reply:?}"), "JackReply { bytes: 6, .. }");
}

/// The rule of `host_of` in `shamir-connect/src/server/limits/lockout.rs`.
#[test]
fn hosts_are_counted_by_the_rule_of_the_shamir_connect_lockout() {
    let same_host = [
        ("2001:db8:1:2::1", "2001:db8:1:2:ffff:ffff:ffff:ffff"),
        ("192.0.2.1", "::ffff:192.0.2.1"),
    ];
    for (first, second) in same_host {
        let admission = Arc::new(hosts(1, 9));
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
        let admission = Arc::new(hosts(1, 9));
        let _token = admission.admit(first.parse().unwrap()).unwrap();
        assert!(admission.admit(second.parse().unwrap()).is_ok(), "{second}");
    }
}

#[test]
fn active_and_rate_limits_are_distinct_and_refill_in_a_later_window() {
    let admission = hosts(1, 2);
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
    let admission = hosts(2, 9);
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
    let admission = hosts(2, usize::MAX);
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
    let admission = hosts(3, usize::MAX);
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
fn body_bytes_are_counted_per_host_and_given_back() {
    let hosts = Arc::new(hosts(2, 9));
    let first = hosts.admit(host(1)).unwrap();
    let second = hosts.admit(host(1)).unwrap();
    let other = hosts.admit(host(2)).unwrap();
    assert!(first.take_body_bytes(6));
    assert!(!second.take_body_bytes(5));
    assert!(second.take_body_bytes(4));
    assert!(!first.take_body_bytes(1));
    assert!(other.take_body_bytes(10));
    first.give_body_bytes(6);
    assert!(!second.take_body_bytes(7));
    assert!(second.take_body_bytes(6));
}

#[test]
fn active_requests_are_counted_per_key_and_leave_no_entry() {
    let keys = Arc::new(KeyAdmission::new(2));
    let first = keys.admit("alice").unwrap();
    let second = keys.admit("alice").unwrap();
    assert!(keys.admit("alice").is_none());
    let _other = keys.admit("bob").unwrap();
    drop(first);
    let third = keys.admit("alice").unwrap();
    assert!(keys.admit("alice").is_none());
    drop((second, third));
    assert!(!keys.tracks("alice"));
    assert!(keys.tracks("bob"));
}

/// The buffer of one socket read, of which a peer that sends slowly fills one byte.
struct ReadBuffer {
    bytes: [u8; 8192],
    live: Arc<AtomicUsize>,
}

impl AsRef<[u8]> for ReadBuffer {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for ReadBuffer {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A body whose parts are single bytes, each of a read buffer of its own.
struct SlowBody {
    left: usize,
    live: Arc<AtomicUsize>,
}

impl Body for SlowBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        assert_eq!(self.live.load(Ordering::SeqCst), 0, "a read buffer is kept");
        if self.left == 0 {
            return Poll::Ready(None);
        }
        self.left -= 1;
        self.live.fetch_add(1, Ordering::SeqCst);
        let buffer = Bytes::from_owner(ReadBuffer {
            bytes: [b'x'; 8192],
            live: Arc::clone(&self.live),
        });
        Poll::Ready(Some(Ok(Frame::data(buffer.slice(..1)))))
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left as u64)
    }
}

/// Kept parts pin 8 KiB for every byte, outside of what the budget sees.
#[tokio::test]
async fn no_read_buffer_outlives_the_copy_of_its_bytes() {
    const LENGTH: usize = 70_000;
    let live = Arc::new(AtomicUsize::new(0));
    let body = SlowBody {
        left: LENGTH,
        live: Arc::clone(&live),
    };
    let mut charged = 0;
    let collected = collect_body(body, LENGTH, PATIENCE, |bytes| {
        charged += bytes;
        Ok(())
    })
    .await
    .ok()
    .unwrap();
    assert_eq!(live.load(Ordering::SeqCst), 0);
    assert_eq!(charged, LENGTH);
    assert_eq!(collected.len(), LENGTH);
    assert!(collected.iter().all(|byte| *byte == b'x'));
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

#[tokio::test]
async fn unknown_and_inactive_at_head_each_run_rejected_verification() {
    let server = PipeServer::new(required_limits(), Dispatch::default());
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"jack.session.open","arguments":{{"suite":"enc1","public_key":"{}"}}}}}}"#,
        mcp_jack::encoding::encode_b64url(&[7; 32]),
    );

    // An unknown key takes the dummy-key verification path but can never be audited.
    let unknown_auth = auth_line(&mcp_jack::encoding::encode_b64url(&[9; 32]), wall_seconds());
    let mut unknown = server.connect(1, 8192);
    unknown
        .send(expect_continue_head(&unknown_auth, &body))
        .await;
    unknown.continue_signal().await;
    unknown.send(&body).await;
    assert!(unknown.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        unknown.end().await,
        [crate::JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
    assert_eq!(server.rejected_verification_checks(), 1);
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 0);

    // This registered key is already inactive when its head is classified. Its valid signature
    // is verified and audited, while the response remains indistinguishable from an unknown key.
    server.set_active(false);
    let request = signed_request(&*server.signer, &body);
    let (signed_head, signed_body) = request.split_once("\r\n\r\n").unwrap();
    let head = signed_head.replacen(
        "Content-Length:",
        "Expect: 100-continue\r\nContent-Length:",
        1,
    );
    let mut inactive = server.connect(2, 8192);
    inactive.send(format!("{head}\r\n\r\n")).await;
    inactive.continue_signal().await;
    inactive.send(signed_body).await;
    assert!(inactive.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        inactive.end().await,
        [crate::JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
    assert_eq!(server.rejected_verification_checks(), 2);
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn sdk_lookup_refuses_a_key_revoked_between_head_and_body() {
    let server = PipeServer::new(required_limits(), Dispatch::default());
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"jack.session.open","arguments":{{"suite":"enc1","public_key":"{}"}}}}}}"#,
        mcp_jack::encoding::encode_b64url(&[7; 32]),
    );

    // The dummy key runs the same rejected verification path, but cannot produce an audit.
    let dummy_auth = auth_line(&mcp_jack::encoding::encode_b64url(&[9; 32]), wall_seconds());
    let mut dummy = server.connect(1, 8192);
    dummy.send(expect_continue_head(&dummy_auth, &body)).await;
    dummy.continue_signal().await;
    dummy.send(&body).await;
    assert!(dummy.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        dummy.end().await,
        [crate::JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
    assert_eq!(server.rejected_verification_checks(), 1);
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 0);

    // Sign the real session-open shape, then revoke after its head was admitted and before the
    // body arrives. The signature verifies for audit, although the request receives 401.
    let request = signed_request(&*server.signer, &body);
    let (signed_head, signed_body) = request.split_once("\r\n\r\n").unwrap();
    let head = signed_head.replacen(
        "Content-Length:",
        "Expect: 100-continue\r\nContent-Length:",
        1,
    );
    let mut revoked = server.connect(2, 8192);
    revoked.send(format!("{head}\r\n\r\n")).await;
    revoked.continue_signal().await;
    server.set_active(false);
    revoked.send(signed_body).await;
    assert!(revoked.reply().await.starts_with("HTTP/1.1 401 "));
    assert_eq!(
        revoked.end().await,
        [crate::JackServerEvent::AuthenticationRefused(
            crate::JackAuthenticationRefusal::UnknownKey
        )]
    );
    assert_eq!(server.rejected_verification_checks(), 2);
    assert_eq!(server.inactive_verified.load(Ordering::SeqCst), 1);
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
