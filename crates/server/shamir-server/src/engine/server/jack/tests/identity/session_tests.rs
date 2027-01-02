//! One session per key: opened once, counted, ended when idle.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Barrier};

use futures_util::future::join_all;
use shamir_connect::common::credential::{HolderVerifier, UserPublicKey};
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::audit_chain::AuditEntry;
use shamir_connect::server::family::snapshot::{
    NewFamily, MAX_ADMISSIONS_PER_FAMILY, MAX_FAMILIES_PER_USER, SESSION_IDLE_TTL_NS,
};
use shamir_connect::server::ACTIVE_WINDOW_NS;
use shamir_server_security::jack_key_id;

use super::super::support::{
    assert_not_applied, audited, seed_of, Direct as DirectFlow, JackServer,
};
use crate::engine::server::jack::identity::{
    DirectoryKeys, KeyHolder, KeySessions, SessionRefusal,
};

const PING: &str = r#"{"op": "ping"}"#;

/// The network of every caller over the loopback interface.
const LOOPBACK: &str = "V4([127, 0, 0])";

fn details_of(entry: &AuditEntry) -> serde_json::Value {
    rmp_serde::from_slice(&entry.details_canonical_msgpack).expect("details")
}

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
            keys: DirectoryKeys::new(Arc::clone(&services.user_dir), Arc::clone(&services.audit)),
            sessions: KeySessions::new(services, "direct", idle_limit_ns),
            key_id: jack_key_id(&public_key),
        }
    }

    fn holder(&self) -> KeyHolder {
        self.keys.holder(&self.key_id).expect("the key of alice")
    }
}

const HOME: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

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
    assert_eq!(
        (entry.transport.as_str(), entry.ip_subnet.as_str()),
        ("jack", LOOPBACK)
    );
    assert_eq!(details_of(entry)["kid"], kid);
    // The family is open for this listener alone.
    let identity = server.services.families.family_ids_of_user(&alice_id)[0];
    let family = server.services.families.snapshot_of(&identity);
    assert_eq!(
        family.expect("family").audience,
        "jack:https://db.example.test/mcp"
    );
    server.stop().await;
}

/// A stolen key that is used while its owner's session is open leaves a trace
/// of where.
#[tokio::test]
async fn a_key_used_from_another_network_is_told_once_for_each() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let direct = Direct::new(&server, u64::MAX);
    for peer in [
        "127.0.0.1",
        "203.0.113.5",
        "127.0.0.1",
        // The network of the second.
        "203.0.113.9",
        "2001:db8::1",
    ] {
        let peer = peer.parse().expect("an address");
        let admitted = direct
            .sessions
            .admit(&direct.key_id, &direct.holder(), peer);
        admitted.expect("a place");
    }
    let used = audited(&server.audit, "auth_success");
    let told: Vec<(&str, &str)> = used
        .iter()
        .map(|entry| (entry.result.as_str(), entry.ip_subnet.as_str()))
        .collect();
    assert_eq!(
        told,
        [
            ("key_login", LOOPBACK),
            ("new_network", "V4([203, 0, 113])"),
            ("new_network", "V6([32, 1, 13, 184, 0, 0, 0, 0])"),
        ]
    );
    assert!(used
        .iter()
        .all(|entry| entry.session_id_prefix == used[0].session_id_prefix));

    // The holder of the key cannot fill the log with addresses.
    for network in 0..64 {
        let peer = IpAddr::from([198, 51, network, 1]);
        let admitted = direct
            .sessions
            .admit(&direct.key_id, &direct.holder(), peer);
        admitted.expect("a place");
    }
    assert_eq!(audited(&server.audit, "auth_success").len(), 16);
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
            let admitted = direct.sessions.admit(&direct.key_id, &holder, HOME);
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

#[tokio::test]
async fn repeated_logout_reopens_with_bounded_open_audit_and_one_stamp() {
    const OPENINGS_PER_WINDOW: usize = 2;
    const ATTEMPTS: usize = 12;

    let direct = DirectFlow::start().await;
    let opening_at = UnixNanos::now().0;
    direct.sessions.set_fixed_now_for_test(opening_at);

    let mut successful = 0;
    for attempt in 0..ATTEMPTS {
        let reply = direct
            .ask(r#"{"op": "logout", "other_sessions": false}"#)
            .await;
        if attempt < OPENINGS_PER_WINDOW {
            assert_eq!(reply["kind"], "sessions_ended", "{reply}");
            assert_eq!(reply["count"], 1, "{reply}");
            successful += 1;
        } else {
            assert_not_applied(&reply, "server_busy");
            assert_eq!(reply["retryable"], true, "{reply}");
        }
    }
    assert_eq!(successful, OPENINGS_PER_WINDOW);

    assert!(
        direct
            .server
            .services
            .handler
            .cancel_refusal_audit()
            .drain()
            .await,
        "logout audit jobs did not drain"
    );
    direct
        .server
        .services
        .user_dir
        .background_jobs()
        .settle(tokio::time::Instant::now() + std::time::Duration::from_secs(10))
        .await
        .expect("the key-use stamp finished");

    let opened = audited(&direct.server.audit, "auth_success");
    assert_eq!(
        opened.len(),
        OPENINGS_PER_WINDOW,
        "only admitted logouts open sessions"
    );
    assert!(opened
        .windows(2)
        .all(|entries| entries[0].session_id_prefix != entries[1].session_id_prefix));

    let logout_events = audited(&direct.server.audit, "logout");
    assert_eq!(
        logout_events.len(),
        OPENINGS_PER_WINDOW,
        "each admitted logout is audited once"
    );
    assert!(logout_events.iter().all(|event| opened
        .iter()
        .any(|entry| entry.session_id_prefix == event.session_id_prefix)));
    for event in &logout_events {
        assert_eq!(
            (event.user.as_str(), event.result.as_str()),
            ("alice", "ok")
        );
        let details = details_of(event);
        assert_eq!(details["user"], "alice");
        assert_eq!(details["ended"], 1);
    }
    assert_eq!(direct.sessions.stamp_count(), 1);
    direct.server.stop().await;
}

#[tokio::test]
async fn repeated_session_ends_reopen_but_stamp_the_key_once_and_cap_audit_opens() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let direct = Direct::new(&server, u64::MAX);

    let opening_at = UnixNanos::now().0;
    for _ in 0..2 {
        let admitted = direct
            .sessions
            .admit_at(&direct.key_id, &direct.holder(), HOME, opening_at)
            .expect("key session reopens");
        let identity = *admitted.identity();
        drop(admitted);
        assert!(server.services.families.has_family(&identity));
        direct.sessions.end_all();
        assert!(!server.services.families.has_family(&identity));
    }
    assert_eq!(
        direct
            .sessions
            .admit_at(&direct.key_id, &direct.holder(), HOME, opening_at)
            .err(),
        Some(SessionRefusal::KeyOpeningRateLimited),
        "two openings are allowed per key each second"
    );
    server
        .services
        .user_dir
        .background_jobs()
        .settle(tokio::time::Instant::now() + std::time::Duration::from_secs(10))
        .await
        .expect("the key-use stamp finished");
    assert_eq!(direct.sessions.stamp_count(), 1);
    assert_eq!(audited(&server.audit, "auth_success").len(), 2);
    server.stop().await;
}

#[tokio::test]
async fn same_subnet_keys_have_independent_two_openings_per_second_budgets() {
    let server = JackServer::start().await;
    server.user("alice", false);
    let first_seed = [1; 32];
    let second_seed = [2; 32];
    server.enroll("alice", first_seed);
    server.enroll("alice", second_seed);
    let first_key =
        shamir_server_security::jack_key_id(&Ed25519Keypair::from_seed(&first_seed).public_bytes());
    let second_key = shamir_server_security::jack_key_id(
        &Ed25519Keypair::from_seed(&second_seed).public_bytes(),
    );
    let direct = Direct::new(&server, u64::MAX);
    let holder_for = |kid: &str| direct.keys.holder(kid).expect("enrolled key");
    let remote: IpAddr = "203.0.113.7".parse().expect("address");
    let opening_at = UnixNanos::now().0;

    for _ in 0..2 {
        let admitted = direct
            .sessions
            .admit_at(&first_key, &holder_for(&first_key), HOME, opening_at)
            .expect("first key opens twice in its window");
        drop(admitted);
        direct.sessions.end_all();
    }
    assert_eq!(
        direct
            .sessions
            .admit_at(&first_key, &holder_for(&first_key), HOME, opening_at)
            .err(),
        Some(SessionRefusal::KeyOpeningRateLimited)
    );
    assert_eq!(
        direct
            .sessions
            .admit_at(&first_key, &holder_for(&first_key), remote, opening_at)
            .err(),
        Some(SessionRefusal::KeyOpeningRateLimited),
        "the exhausted key is limited on every subnet"
    );

    let admitted = direct
        .sessions
        .admit_at(&second_key, &holder_for(&second_key), HOME, opening_at)
        .expect("key B opens on the same subnet after key A is exhausted");
    drop(admitted);
    direct.sessions.end_all();
    assert_eq!(audited(&server.audit, "auth_success").len(), 3);
    server.stop().await;
}

#[tokio::test]
async fn subnet_opening_limit_refusal_refunds_the_actual_charged_windows() {
    const SUBNET_LIMIT: usize = 50;
    let server = JackServer::start().await;
    let seeds: Vec<[u8; 32]> = (1..=51).map(|seed| [seed; 32]).collect();
    let mut key_ids = Vec::with_capacity(seeds.len());
    for (index, seed) in seeds.iter().enumerate() {
        let owner = format!("user{index}");
        server.user(&owner, false);
        server.enroll(&owner, *seed);
        key_ids.push(jack_key_id(&Ed25519Keypair::from_seed(seed).public_bytes()));
    }
    let keys = key_ids;
    let direct = Direct::new(&server, u64::MAX);
    let holder_for = |kid: &str| direct.keys.holder(kid).expect("enrolled key");
    let late_clock = UnixNanos::now().0;
    let full_subnet_window = late_clock + ns::SECOND;
    let remote: IpAddr = "198.51.100.9".parse().expect("address");

    for key in &keys[..SUBNET_LIMIT] {
        let admitted = direct
            .sessions
            .admit_at(key, &holder_for(key), HOME, full_subnet_window)
            .expect("the first N openings pass");
        drop(admitted);
        direct.sessions.end_all();
    }
    let last_key = &keys[SUBNET_LIMIT];
    let admitted = direct
        .sessions
        .admit_at(last_key, &holder_for(last_key), remote, full_subnet_window)
        .expect("the key has one opening in the newer window");
    drop(admitted);
    direct.sessions.end_all();
    assert_eq!(
        direct
            .sessions
            .admit_at(last_key, &holder_for(last_key), HOME, late_clock)
            .err(),
        Some(SessionRefusal::SubnetRateLimited),
        "the N+1 opening is refused and charged to the newer subnet window"
    );
    let admitted = direct
        .sessions
        .admit_at(last_key, &holder_for(last_key), remote, late_clock)
        .expect("the refusal refunded the key's actual newer window");
    drop(admitted);
    direct.sessions.end_all();
    assert_eq!(
        direct
            .sessions
            .admit_at(last_key, &holder_for(last_key), remote, late_clock)
            .err(),
        Some(SessionRefusal::KeyOpeningRateLimited),
        "the refused reservation was refunded; exactly two openings remain charged"
    );

    let next_window = full_subnet_window + ns::SECOND;
    for key in &keys[..SUBNET_LIMIT] {
        let admitted = direct
            .sessions
            .admit_at(key, &holder_for(key), HOME, next_window)
            .expect("the N openings pass in the next window");
        drop(admitted);
        direct.sessions.end_all();
    }
    assert_eq!(
        direct
            .sessions
            .admit_at(last_key, &holder_for(last_key), HOME, next_window)
            .err(),
        Some(SessionRefusal::SubnetRateLimited),
        "the N+1 opening is refused in the next window too"
    );
    server.stop().await;
}

#[tokio::test]
async fn a_slow_stamp_blocks_a_reopen_after_a_minute() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let direct = Direct::new(&server, u64::MAX);
    let stamp_started = Arc::new(Barrier::new(2));
    let stamp_release = Arc::new(Barrier::new(2));
    direct
        .sessions
        .block_stamp_with(Arc::clone(&stamp_started), Arc::clone(&stamp_release));

    let opened_at = UnixNanos::now().0;
    let admitted = direct
        .sessions
        .admit_at(&direct.key_id, &direct.holder(), HOME, opened_at)
        .expect("first opening");
    drop(admitted);
    tokio::task::spawn_blocking(move || stamp_started.wait())
        .await
        .expect("stamp reached its test gate");

    direct.sessions.end_all();
    let reopened = direct.sessions.admit_at(
        &direct.key_id,
        &direct.holder(),
        HOME,
        opened_at + ns::MINUTE + 1,
    );

    tokio::task::spawn_blocking(move || stamp_release.wait())
        .await
        .expect("stamp released");
    server
        .services
        .user_dir
        .background_jobs()
        .settle(tokio::time::Instant::now() + std::time::Duration::from_secs(10))
        .await
        .expect("the blocked stamp finished");
    assert_eq!(direct.sessions.stamp_count(), 1, "no second stamp started");
    drop(reopened.expect("the key can reopen after a minute"));
    server.stop().await;
}

/// A running request keeps its session; after it the session idles out.
#[tokio::test]
async fn an_unused_session_ends_and_a_used_one_does_not() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let direct = Direct::new(&server, 0);
    let families = &server.services.families;

    let running = direct
        .sessions
        .admit(&direct.key_id, &direct.holder(), HOME);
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
    let second_at = UnixNanos::now().0 + ns::SECOND;
    let second = direct
        .sessions
        .admit_at(&direct.key_id, &direct.holder(), HOME, second_at);
    let second = *second.expect("a place").identity();
    let third = direct.sessions.admit_at(
        &direct.key_id,
        &direct.holder(),
        HOME,
        second_at + ns::SECOND,
    );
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
    // A session gives way when nothing has used it for a minute.
    let now = UnixNanos::now().0 - ACTIVE_WINDOW_NS - ns::SECOND;
    let mut in_use = Vec::new();
    for _ in 0..MAX_FAMILIES_PER_USER {
        let opened = families.open_family(family_of(alice_id), now);
        let permit = families.admit(&opened.expect("open").handle, now);
        in_use.push(permit.expect("admit"));
    }

    let refused = alice.ask(PING).await;
    assert_not_applied(&refused, "server_busy");
    assert_eq!(refused["retryable"], true, "{refused}");
    assert_eq!(families.user_family_count(&alice_id), MAX_FAMILIES_PER_USER);
    // Told once a minute, however often the key comes back.
    assert_not_applied(&alice.ask(PING).await, "server_busy");
    let failed = audited(&server.audit, "auth_failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(
        (failed[0].user.as_str(), failed[0].ip_subnet.as_str()),
        ("alice", LOOPBACK)
    );
    assert_eq!(details_of(&failed[0])["reason"], "session_limit");

    // An unused session gives way, and the audit log says which.
    let unused = in_use.pop().expect("a permit");
    let sid = unused.snapshot().internal_identity;
    drop(unused);
    assert_eq!(alice.ask(PING).await["kind"], "pong");
    assert_eq!(families.user_family_count(&alice_id), MAX_FAMILIES_PER_USER);
    let evicted = audited(&server.audit, "session_evicted");
    assert_eq!(evicted.len(), 1);
    assert_eq!(evicted[0].session_id_prefix, sid.as_bytes()[..8]);
    assert_eq!(
        (evicted[0].user.as_str(), evicted[0].result.as_str()),
        ("alice", "max_sessions_lru")
    );
    server.stop().await;
}

/// The new session takes the place of one old one, in the families and in the
/// rows, and ends no second one.
#[tokio::test]
async fn a_new_session_ends_only_the_one_whose_place_it_takes() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let long_ago = UnixNanos::now().0 - 2 * ACTIVE_WINDOW_NS;
    let mut first = None;
    let mut open = Vec::new();
    for n in 0..MAX_FAMILIES_PER_USER as u64 {
        let direct = Direct::new(&server, u64::MAX);
        let admitted =
            direct
                .sessions
                .admit_at(&direct.key_id, &direct.holder(), HOME, long_ago + n);
        let identity = *admitted.expect("a place").identity();
        first.get_or_insert(identity);
        open.push(direct);
    }
    let direct = Direct::new(&server, u64::MAX);
    let admitted = direct
        .sessions
        .admit(&direct.key_id, &direct.holder(), HOME);
    admitted.expect("a place");

    assert_eq!(
        server.services.families.family_count(),
        MAX_FAMILIES_PER_USER
    );
    assert_eq!(server.services.sessions.len(), MAX_FAMILIES_PER_USER);
    let evicted = audited(&server.audit, "session_evicted");
    assert_eq!(evicted.len(), 1);
    let first = first.expect("sixteen sessions");
    assert_eq!(evicted[0].session_id_prefix, first.as_bytes()[..8]);
    server.stop().await;
}

#[tokio::test]
async fn a_key_with_too_many_running_requests_is_told_to_wait() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let direct = Direct::new(&server, u64::MAX);
    let mut running = Vec::new();
    for _ in 0..MAX_ADMISSIONS_PER_FAMILY {
        let admitted = direct
            .sessions
            .admit(&direct.key_id, &direct.holder(), HOME);
        running.push(admitted.expect("a place"));
    }
    let refused = direct
        .sessions
        .admit(&direct.key_id, &direct.holder(), HOME);
    assert_eq!(refused.err(), Some(SessionRefusal::TooManyRequests));

    running.pop();
    let admitted = direct
        .sessions
        .admit(&direct.key_id, &direct.holder(), HOME);
    assert!(admitted.is_ok());
    server.stop().await;
}
