//! The series of the listener.

use std::sync::Arc;

use metrics_exporter_prometheus::PrometheusBuilder;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_query_named::Outcome;
use shamir_server_security::jack_key_id;
use shamir_transport_jack::{
    JackAuthenticationRefusal, JackKeyStore as _, JackReceipt as _, JackServerEvent,
    JackServerObserver as _, JackTimeoutPhase,
};

use super::support::{audited, enroll_key, insert_user, kept_audit};
use crate::engine::server::jack::identity::DirectoryKeys;
use crate::engine::server::jack::observe::{
    show_sessions, show_zero_counters, RequestOutcome, RequestRecord, TransportMetrics,
};
use crate::user_directory::FjallUserDirectory;

/// What a scrape shows after `work`.
fn scraped(work: impl FnOnce()) -> String {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    metrics::with_local_recorder(&recorder, work);
    handle.render()
}

fn assert_shows(text: &str, line: &str) {
    assert!(
        text.lines().any(|shown| shown == line),
        "no {line} in\n{text}"
    );
}

#[test]
fn every_authentication_connection_result_is_exported_at_zero() {
    let text = scraped(show_zero_counters);
    for result in [
        "auth_missing",
        "auth_malformed",
        "auth_unsupported_version",
        "auth_unknown_key",
        "auth_inactive_key",
        "auth_timestamp",
        "auth_signature",
        "auth_replay",
        "auth_unavailable",
        "auth_encryption_required",
        "auth_encryption_session",
        "auth_decryption",
        "auth_session_limit",
        "auth_other",
    ] {
        assert_shows(
            &text,
            &format!("shamir_jack_connections_total{{result=\"{result}\"}} 0"),
        );
    }
}

#[test]
fn connections_and_requests_are_counted_by_what_became_of_them() {
    let (audit, writer) = kept_audit();
    let text = scraped(|| {
        show_zero_counters();
        show_sessions(2);
        for event in [
            JackServerEvent::Served,
            JackServerEvent::Served,
            JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::UnknownKey),
            JackServerEvent::Timeout(JackTimeoutPhase::Dispatch),
            JackServerEvent::DispatchCut,
            JackServerEvent::KeyRequestLimit,
            JackServerEvent::AddressBufferLimit,
        ] {
            TransportMetrics.on_event(event);
        }
        let answered = |request_id| {
            let mut record = Box::new(RequestRecord::new(Arc::clone(&writer), request_id));
            record.starts(None, None, Outcome::NotApplied);
            record.ended(RequestOutcome::Answered);
            record
        };
        answered(1).delivered();
        // The same, but its reply did not reach the caller.
        drop(answered(2));
        // Cut before the handler had it.
        drop(RequestRecord::new(Arc::clone(&writer), 3));
    });
    for line in [
        "shamir_jack_connections_total{result=\"served\"} 2",
        "shamir_jack_connections_total{result=\"auth_unknown_key\"} 1",
        "shamir_jack_connections_total{result=\"timeout_dispatch\"} 1",
        "shamir_jack_connections_total{result=\"dispatch_cut\"} 1",
        "shamir_jack_connections_total{result=\"key_request_limit\"} 1",
        "shamir_jack_connections_total{result=\"address_buffer_limit\"} 1",
        "shamir_jack_requests_total{outcome=\"answered\"} 1",
        "shamir_jack_requests_total{outcome=\"lost\"} 1",
        "shamir_jack_requests_total{outcome=\"not_run\"} 1",
        "shamir_jack_requests_total{outcome=\"not_shown\"} 0",
        "shamir_jack_ambiguous_keys_total 0",
        "shamir_jack_sessions 2",
    ] {
        assert_shows(&text, line);
    }
    // No write is among them, so nothing was lost that the log must tell.
    assert!(audited(&audit, "jack_reply_lost").is_empty());
}

#[test]
fn a_key_of_two_accounts_is_counted_each_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    let users = Arc::new(FjallUserDirectory::open(dir.path().join("users")).expect("directory"));
    users.attach_jack_key_index().expect("key index");
    for name in ["alice", "bob"] {
        insert_user(&users, name, false);
        enroll_key(&users, name, [7; 32]);
    }
    let (audit, writer) = kept_audit();
    let keys = DirectoryKeys::new(Arc::clone(&users), Arc::clone(&writer));
    let shared = jack_key_id(&Ed25519Keypair::from_seed(&[7; 32]).public_bytes());
    let text = scraped(|| {
        assert!(keys.lookup(&shared).is_none());
        assert!(keys.holder(&shared).is_none());
    });
    assert_shows(&text, "shamir_jack_ambiguous_keys_total 2");
    assert!(audited(&audit, "auth_failed").is_empty());
}
