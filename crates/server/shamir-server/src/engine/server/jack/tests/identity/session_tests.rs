//! One session per key: opened once, counted, ended when idle.

use std::sync::{Arc, Barrier};

use futures_util::future::join_all;
use shamir_connect::common::credential::{HolderVerifier, UserPublicKey};
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::family::snapshot::{
    NewFamily, MAX_ADMISSIONS_PER_FAMILY, MAX_FAMILIES_PER_USER, SESSION_IDLE_TTL_NS,
};
use shamir_server_security::jack_key_id;

use super::super::support::{assert_not_applied, audited, seed_of, JackServer};
use crate::engine::server::jack::identity::{
    DirectoryKeys, KeyHolder, KeySessions, SessionRefusal,
};

const PING: &str = r#"{"op": "ping"}"#;

/// Sessions of their own over the stores of `server`, and alice's key in them.
struct Direct {
    sessions: KeySessions,
    keys: DirectoryKeys,
    key_id: String,
}

impl Direct {
    fn new(server: &JackServer, idle_limit_ns: u64) -> Self {
        let public_key = Ed25519Keypair::from_seed(&seed_of("alice")).public_bytes();
        let services = server.services.clone();
        Self {
            keys: DirectoryKeys::new(Arc::clone(&services.user_dir)),
            sessions: KeySessions::new(services, "direct", idle_limit_ns),
            key_id: jack_key_id(&public_key),
        }
    }

    fn holder(&self) -> KeyHolder {
        self.keys.holder(&self.key_id).expect("the key of alice")
    }
}

/// Return once the clock shows a later time than now.
fn let_the_clock_move() {
    let before = UnixNanos::now().0;
    while UnixNanos::now().0 <= before {
        std::thread::yield_now();
    }
}

fn family_of(user_id: [u8; 16]) -> NewFamily {
    NewFamily {
        user_id,
        credential_id: "other".to_owned(),
        credential_epoch: 0,
        audience: "db.example.test".to_owned(),
        origin: None,
        binding: SessionBindingProfile::new(
            "tcp".to_owned(),
            TransportKind::Tcp,
            BindingMode::None,
            [0; 32],
        ),
        holder: HolderVerifier::Ed25519(UserPublicKey::from_bytes([5; 32])),
    }
}

#[tokio::test]
async fn the_requests_of_a_key_share_one_session_named_in_the_audit() {
    let server = JackServer::start().await;
    let alice_id = server.user("alice", false);
    let kid = server.enroll("alice", seed_of("alice"));
    let alice = server.client(seed_of("alice")).await;
    for _ in 0..3 {
        assert_eq!(alice.ask(PING).await["kind"], "pong");
    }
    assert_eq!(server.services.families.user_family_count(&alice_id), 1);

    let opened = audited(&server.audit, "auth_success");
    assert_eq!(opened.len(), 1);
    let entry = &opened[0];
    assert_eq!(
        (entry.user.as_str(), entry.result.as_str()),
        ("alice", "key_login")
    );
    assert_eq!(entry.transport, "jack");
    let details: serde_json::Value =
        rmp_serde::from_slice(&entry.details_canonical_msgpack).expect("details");
    assert_eq!(details["kid"], kid);
    // The family is open for this listener alone.
    let identity = server.services.families.family_ids_of_user(&alice_id)[0];
    let family = server.services.families.snapshot_of(&identity);
    assert_eq!(
        family.expect("family").audience,
        "jack:https://db.example.test/mcp"
    );
    server.stop().await;
}

/// All callers start at once; only the first opens a session.
#[tokio::test]
async fn first_requests_at_once_open_one_session() {
    const CALLERS: usize = 8;
    let server = JackServer::start().await;
    let alice_id = server.user("alice", false);
    server.enroll("alice", seed_of("alice"));
    let direct = Arc::new(Direct::new(&server, u64::MAX));
    let start = Arc::new(Barrier::new(CALLERS));
    let callers = (0..CALLERS).map(|_| {
        let (direct, start) = (Arc::clone(&direct), Arc::clone(&start));
        tokio::task::spawn_blocking(move || {
            let holder = direct.holder();
            start.wait();
            let admitted = direct.sessions.admit(&direct.key_id, &holder);
            *admitted.expect("a place").identity().as_bytes()
        })
    });
    let mut sids = Vec::new();
    for sid in join_all(callers).await {
        sids.push(sid.expect("caller"));
    }
    sids.dedup();
    assert_eq!(sids.len(), 1);
    assert_eq!(server.services.families.user_family_count(&alice_id), 1);
    assert_eq!(audited(&server.audit, "auth_success").len(), 1);
    server.stop().await;
}

/// A running request keeps its session; after it the session idles out.
#[tokio::test]
async fn an_unused_session_ends_and_a_used_one_does_not() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let direct = Direct::new(&server, 0);
    let families = &server.services.families;

    let running = direct.sessions.admit(&direct.key_id, &direct.holder());
    let running = running.expect("a place");
    let first = *running.identity();
    let_the_clock_move();
    direct.sessions.sweep();
    assert!(families.has_family(&first), "a request was running");

    drop(running);
    let_the_clock_move();
    direct.sessions.sweep();
    assert!(!families.has_family(&first));
    let sessions = &server.services.sessions;
    assert!(sessions.peek(first.as_bytes()).is_none());

    // Without a sweep the next request finds the idle session and replaces it.
    let second = direct.sessions.admit(&direct.key_id, &direct.holder());
    let second = *second.expect("a place").identity();
    let_the_clock_move();
    let third = direct.sessions.admit(&direct.key_id, &direct.holder());
    let third = *third.expect("a place").identity();
    assert_ne!(second, third);
    assert!(!families.has_family(&second));
    server.stop().await;
}

/// The store of all sessions ends one by its own rules; the key gets another.
#[tokio::test]
async fn an_expired_session_is_replaced_by_the_next_request() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    assert_eq!(alice.ask(PING).await["kind"], "pong");
    let later = UnixNanos::now().0 + SESSION_IDLE_TTL_NS + 1;
    assert_eq!(server.services.families.gc_expired(later), 1);

    assert_eq!(alice.ask(PING).await["kind"], "pong");
    assert_eq!(server.services.families.family_count(), 1);
    assert_eq!(audited(&server.audit, "auth_success").len(), 2);
    server.stop().await;
}

/// The session counts to the limit of its account, whose other sessions all
/// run requests here.
#[tokio::test]
async fn an_account_with_all_its_sessions_in_use_is_told_to_wait() {
    let server = JackServer::start().await;
    let alice_id = server.user("alice", false);
    server.enroll("alice", seed_of("alice"));
    let alice = server.client(seed_of("alice")).await;
    let families = &server.services.families;
    let mut in_use = Vec::new();
    for _ in 0..MAX_FAMILIES_PER_USER {
        let now = UnixNanos::now().0;
        let opened = families.open_family(family_of(alice_id), now);
        let permit = families.admit(&opened.expect("open").handle, now);
        in_use.push(permit.expect("admit"));
    }

    let refused = alice.ask(PING).await;
    assert_not_applied(&refused, "server_busy");
    assert_eq!(refused["retryable"], true, "{refused}");
    assert_eq!(families.user_family_count(&alice_id), MAX_FAMILIES_PER_USER);

    // An unused session gives way.
    in_use.pop();
    assert_eq!(alice.ask(PING).await["kind"], "pong");
    assert_eq!(families.user_family_count(&alice_id), MAX_FAMILIES_PER_USER);
    server.stop().await;
}

#[tokio::test]
async fn a_key_with_too_many_running_requests_is_told_to_wait() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let direct = Direct::new(&server, u64::MAX);
    let mut running = Vec::new();
    for _ in 0..MAX_ADMISSIONS_PER_FAMILY {
        let admitted = direct.sessions.admit(&direct.key_id, &direct.holder());
        running.push(admitted.expect("a place"));
    }
    let refused = direct.sessions.admit(&direct.key_id, &direct.holder());
    assert_eq!(refused.err(), Some(SessionRefusal::TooManyRequests));

    running.pop();
    let admitted = direct.sessions.admit(&direct.key_id, &direct.holder());
    assert!(admitted.is_ok());
    server.stop().await;
}
