//! Numeric-only production factory follower end-to-end: the follower dials
//! the real leader, applies its rows, and converges to the leader's bookmark
//! and row fingerprint. The raw Pull event bytes are observed without making
//! any assertion about their encoding.
//!
//! Unix-only: the shared seed harness boots a real leader child process
//! (POSIX signals for the kill paths elsewhere in the crate).
#![cfg(unix)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use shamir_client::{Client, ConnectOptions};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::repl::{ReplRequest, ReplResponse};
use shamir_query_types::wire::replicated::ReplicatedEvent as WireReplicatedEvent;
use shamir_server::replication::{
    build_prod_factory, ReplError, ReplSource, ReplSourceFactory, ReplicatorPassword, Subscription,
    SubscriptionSupervisor,
};
use zeroize::Zeroizing;

use crate::seed_recovery_e2e::harness::{child, follower, ops, wire};

const DIAL_ATTEMPTS: u32 = 5;
const DIAL_BACKOFF: Duration = Duration::from_millis(500);

/// Bounded retry for one factory-issued source op on `ReplError::Transport`.
async fn source_hello_with_retry(source: &dyn ReplSource, node_id: &str) -> ReplResponse {
    for attempt in 1..=DIAL_ATTEMPTS {
        match source.hello(node_id).await {
            Ok(reply) => return reply,
            Err(ReplError::Transport(error)) if attempt < DIAL_ATTEMPTS => {
                eprintln!("factory hello attempt {attempt} dropped by the leader child ({error}); retrying");
                tokio::time::sleep(DIAL_BACKOFF).await;
            }
            Err(error) => panic!("factory hello failed: {error:?}"),
        }
    }
    unreachable!("the last attempt returns or panics")
}

/// A production supervisor over `home` with the numeric-only factory.
fn supervisor(
    home: &Arc<ShamirDb>,
    factory: ReplSourceFactory,
    name: &str,
) -> SubscriptionSupervisor {
    SubscriptionSupervisor::new(home.clone(), factory, name)
        .with_poll_wait_ms(200)
        .with_max_iterations(400)
        .with_validate_replicated_payload(false)
}

fn factory(pins: shamir_server::config::UpstreamPins) -> ReplSourceFactory {
    build_prod_factory(
        Some(child::REPLICATOR.to_string()),
        Some(ReplicatorPassword::from(child::REPLICATOR_PW.to_string())),
        "localhost".to_string(),
        pins,
    )
    .expect("replicator credentials resolve")
}

/// A raw Pull client used only to observe the leader's event bytes.
async fn pull_client(addr: SocketAddr) -> Client {
    let opts = {
        let mut new_options = ConnectOptions::new(
            addr,
            "localhost".to_string(),
            child::REPLICATOR.to_string(),
            Zeroizing::new(child::REPLICATOR_PW.as_bytes().to_vec()),
        );
        new_options.accept_new_host = true;
        new_options.connect_timeout = Some(Duration::from_secs(15));
        new_options.request_timeout = Some(Duration::from_secs(35));
        new_options
    };
    let mut last = None;
    for attempt in 1..=DIAL_ATTEMPTS {
        match Client::connect(opts.clone()).await {
            Ok(client) => {
                client
                    .repl(ReplRequest::Hello {
                        proto_ver: 1,
                        node_id: "numeric-factory-probe".to_string(),
                        capabilities: None,
                    })
                    .await
                    .expect("pull client hello");
                return client;
            }
            Err(error) => {
                eprintln!("pull client connect attempt {attempt} failed: {error}; retrying");
                last = Some(error);
                tokio::time::sleep(DIAL_BACKOFF).await;
            }
        }
    }
    panic!(
        "pull client connect failed after {DIAL_ATTEMPTS} attempts: {:?}",
        last.expect("at least one attempt")
    );
}

/// The event bytes of one full Pull from version 0, decoded only with the
/// numeric event DTO; the interior must contain at least one event.
async fn pull_event_bytes(addr: SocketAddr) -> Vec<u8> {
    let client = pull_client(addr).await;
    let req = ReplRequest::Pull {
        db: wire::DB.to_string(),
        repo: wire::REPO.to_string(),
        from_version: 0,
        limit: 1000,
        wait_ms: Some(0),
        capabilities: None,
    };
    for attempt in 1..=DIAL_ATTEMPTS {
        match client.repl(req.clone()).await {
            Ok(ReplResponse::Pull { events, .. }) => {
                let decoded: Vec<WireReplicatedEvent> =
                    wire_decode(&events).expect("Pull event interior is numeric");
                assert!(!decoded.is_empty(), "Pull must contain committed events");
                assert_eq!(
                    events,
                    wire_encode(&decoded).expect("canonical numeric event bytes")
                );
                assert!(
                    events.contains(&0xC4) || events.contains(&0xC5),
                    "record keys/values use bin markers"
                );
                return events;
            }
            Ok(other) => panic!("expected Pull reply, got {other:?}"),
            Err(error) if attempt < DIAL_ATTEMPTS => {
                eprintln!("probe pull attempt {attempt} failed: {error}; retrying");
                tokio::time::sleep(DIAL_BACKOFF).await;
            }
            Err(error) => panic!("probe pull failed: {error:?}"),
        }
    }
    unreachable!("the last attempt returns or panics")
}

/// A subscription descriptor pointed at the leader.
fn subscription(upstream: &str) -> Subscription {
    Subscription {
        name: "sub".into(),
        upstream: upstream.to_string(),
        publication: wire::PUBLICATION.into(),
        profile: "seedprof".into(),
        state: "active".into(),
        binding_generation: 0,
        binding_destinations: vec![],
    }
}

/// Wait until the follower has applied the leader's rows: both tables
/// nonempty and the bookmark advanced past the writes.
async fn wait_converged(home: &Arc<ShamirDb>, addr: SocketAddr) {
    follower::wait_until(
        "numeric follower convergence",
        Duration::from_secs(60),
        home,
        addr,
        || {
            let home = home.clone();
            async move {
                follower::bookmark(&home).await > 0
                    && !follower::rows(&home, wire::TABLES[0]).await.is_empty()
                    && !follower::rows(&home, wire::TABLES[1]).await.is_empty()
            }
        },
    )
    .await;
}

/// The follower's data fingerprint includes its bookmark and sorted rows.
async fn fingerprint(home: &Arc<ShamirDb>) -> String {
    ops::data_fingerprint(home).await
}

/// Fingerprint the leader's own current bookmark and rows for comparison
/// with the factory-issued follower.
async fn leader_fingerprint(admin: &Client, addr: SocketAddr) -> String {
    let replicator = child::connect(addr, child::REPLICATOR, child::REPLICATOR_PW).await;
    let bookmark = wire::current_version(&replicator).await;
    let mut row_sets = Vec::new();
    for table in wire::TABLES {
        let rows = wire::read_rows(admin, table).await;
        row_sets.push(format!("{table}={rows:?}"));
    }
    format!("bookmark={bookmark}; {}", row_sets.join(";"))
}

/// The numeric-only production factory completes Hello and Pull rounds,
/// applies a nonempty publication, and converges to the leader's own rows
/// and bookmark. The raw Pull event bytes are observed without interpretation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_factory_follower_converges_to_leader() {
    let root = tempfile::tempdir().unwrap();
    let port_lease = child::free_addr();
    let addr = port_lease.addr;
    let mut leader = child::spawn_leader(&root.path().join("leader"), addr).await;
    let admin = child::connect_admin(&leader).await;
    wire::setup_leader(&admin).await;
    wire::put(&admin, wire::TABLES[0], "k1", 1).await;
    wire::put(&admin, wire::TABLES[0], "k2", 2).await;
    wire::put(&admin, wire::TABLES[1], "a1", 3).await;

    let upstream = format!("tcp://{addr}");
    let source = factory(Default::default())(&subscription(&upstream));
    match source_hello_with_retry(source.as_ref(), "numeric-factory-e2e").await {
        ReplResponse::Hello { repos, .. } => {
            let advertised = repos
                .iter()
                .find(|repo| repo.db == wire::DB && repo.repo == wire::REPO)
                .expect("hello must advertise app/main");
            assert!(
                advertised
                    .publications
                    .iter()
                    .any(|publication| publication.create_publication == wire::PUBLICATION),
                "hello must advertise the publication: {:?}",
                advertised.publications,
            );
        }
        other => panic!("hello returned {other:?}"),
    }

    let home = Arc::new(follower::fresh_in_memory().await);
    ops::create_subscription(&home, &upstream, false).await;
    let follower = supervisor(&home, factory(Default::default()), "numeric-factory-e2e");
    follower.reconcile().await;
    wait_converged(&home, addr).await;

    assert_eq!(
        fingerprint(&home).await,
        leader_fingerprint(&admin, addr).await,
        "numeric factory follower diverged from leader rows or bookmark",
    );

    let events = pull_event_bytes(addr).await;
    let decoded: Vec<WireReplicatedEvent> = wire_decode(&events).expect("numeric Pull events");
    assert!(!decoded.is_empty());
    assert_eq!(decoded[0].repo, wire::REPO);
    assert!(!decoded[0].changes.is_empty());
    assert_eq!(decoded[0].changes[0].table, wire::TABLES[0]);
    assert!(!decoded[0].changes[0].key.is_empty());
    assert!(decoded[0].changes[0].value.is_some());

    follower.stop_all().await;
    drop(admin);
    child::kill(&mut leader).await;
}

/// A wrong configured pin still fails with the typed `UpstreamKeyMismatch`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_factory_wrong_pin_still_fails() {
    let root = tempfile::tempdir().unwrap();
    let port_lease = child::free_addr();
    let addr = port_lease.addr;
    let mut leader = child::spawn_leader(&root.path().join("leader"), addr).await;
    let admin = child::connect_admin(&leader).await;
    wire::setup_leader(&admin).await;
    let mut wrong = admin.server_pub_key_pin();
    wrong[0] ^= 1;
    let config = format!("{{\"{addr}\":[\"{}\"]}}", hex::encode(wrong));
    let pins: shamir_server::config::UpstreamPins = serde_json::from_str(&config).unwrap();
    let upstream = format!("tcp://{addr}");
    let source = factory(pins)(&subscription(&upstream));
    let mut outcome = None;
    for attempt in 1..=DIAL_ATTEMPTS {
        match source.hello("pin-check").await {
            Err(ReplError::Transport(error)) if attempt < DIAL_ATTEMPTS => {
                eprintln!("numeric factory pin-check attempt {attempt} dropped by the leader child ({error}); retrying");
                tokio::time::sleep(DIAL_BACKOFF).await;
            }
            other => {
                outcome = Some(other);
                break;
            }
        }
    }
    assert!(
        matches!(
            outcome.as_ref().expect("pin-check produced an outcome"),
            Err(ReplError::UpstreamKeyMismatch { .. })
        ),
        "wrong pin must fail with UpstreamKeyMismatch: {outcome:?}",
    );
    drop(admin);
    child::kill(&mut leader).await;
}

/// The status of subscription `sub` on `home`, waited for.
async fn wait_for_state(home: &Arc<ShamirDb>, addr: SocketAddr, state: &str) {
    follower::wait_until(state, Duration::from_secs(60), home, addr, || {
        let home = home.clone();
        async move {
            let status = follower::status_of(&home, "sub").await;
            status.is_some_and(|row| follower::str_field(&row, "state") == state)
        }
    })
    .await;
}

/// The source drops and re-creates a table: the follower stops instead of
/// putting the new table's rows into its earlier one, converges once the
/// operator re-creates the table, and pulled records are named by the
/// dictionary each event was written under.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replaced_source_table_stops_the_follower_over_the_wire() {
    let root = tempfile::tempdir().unwrap();
    let port_lease = child::free_addr();
    let addr = port_lease.addr;
    let mut leader = child::spawn_leader(&root.path().join("leader"), addr).await;
    let admin = child::connect_admin(&leader).await;
    wire::setup_leader(&admin).await;
    let items = wire::TABLES[0];
    wire::put(&admin, items, "k1", 1).await;

    let upstream = format!("tcp://{addr}");
    let home = Arc::new(follower::fresh_in_memory().await);
    ops::create_subscription(&home, &upstream, false).await;
    let follower = SubscriptionSupervisor::new(
        home.clone(),
        factory(Default::default()),
        "replaced-table-e2e",
    )
    .with_poll_wait_ms(200);
    follower.reconcile().await;
    follower::wait_until("first row", Duration::from_secs(60), &home, addr, || {
        let home = home.clone();
        async move { !follower::rows(&home, items).await.is_empty() }
    })
    .await;
    let held = follower::rows(&home, items).await;

    let mut batch = Batch::new();
    let drop_items = admin
        .sign_op(wire::DB, ddl::drop_table(items))
        .expect("sign drop");
    batch.op("drop", drop_items);
    admin.execute(wire::DB, batch.build()).await.expect("drop");
    let mut batch = Batch::new();
    batch.create_table("create", ddl::create_table(items));
    admin
        .execute(wire::DB, batch.build())
        .await
        .expect("create");
    wire::put(&admin, items, "k2", 2).await;

    wait_for_state(&home, addr, "table_replaced").await;
    assert_eq!(
        follower::rows(&home, items).await,
        held,
        "tables were mixed"
    );

    home.drop_table(wire::DB, wire::REPO, items)
        .await
        .expect("drop follower table");
    home.add_table(wire::DB, wire::REPO, items, false)
        .await
        .expect("create follower table");
    ops::resume(&home).await.expect("resume");
    follower.notify_changed().await;
    let expected = wire::read_rows(&admin, items).await;
    follower::wait_until("new table", Duration::from_secs(60), &home, addr, || {
        let home = home.clone();
        let expected = expected.clone();
        async move { follower::rows(&home, items).await == expected }
    })
    .await;

    let probe = pull_client(addr).await;
    let events: Vec<WireReplicatedEvent> =
        wire_decode(&pull_event_bytes(addr).await).expect("numeric Pull events");
    let first = &events[0];
    assert!(first.dictionary.is_some(), "{first:?}");
    let change = &first.changes[0];
    assert!(change.incarnation.is_some(), "{change:?}");
    let value = change.value.as_deref().expect("a put");
    let named = probe
        .name_record(wire::DB, wire::REPO, first.dictionary, value)
        .await
        .expect("named by the event's dictionary");
    assert_eq!(named.get("id").and_then(|id| id.as_str()), Some("k1"));

    follower.stop_all().await;
    drop(admin);
    child::kill(&mut leader).await;
}

/// A production follower opens a new session after its leader restarts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_factory_follower_reconnects_after_a_leader_restart() {
    let root = tempfile::tempdir().unwrap();
    let port_lease = child::free_addr();
    let addr = port_lease.addr;
    let leader_dir = root.path().join("leader");
    let mut leader = child::spawn_leader(&leader_dir, addr).await;
    let admin = child::connect_admin(&leader).await;
    wire::setup_leader(&admin).await;
    wire::put(&admin, wire::TABLES[0], "k1", 1).await;
    wire::put(&admin, wire::TABLES[1], "a1", 2).await;

    let upstream = format!("tcp://{addr}");
    let home = Arc::new(follower::fresh_in_memory().await);
    ops::create_subscription(&home, &upstream, false).await;
    let follower = SubscriptionSupervisor::new(
        home.clone(),
        factory(Default::default()),
        "numeric-factory-restart",
    )
    .with_poll_wait_ms(200);
    follower.reconcile().await;
    wait_converged(&home, addr).await;
    let before = follower::bookmark(&home).await;

    drop(admin);
    child::kill(&mut leader).await;
    let mut leader = child::spawn_leader(&leader_dir, addr).await;
    let admin = child::connect_admin(&leader).await;
    wire::put(&admin, wire::TABLES[0], "k2", 3).await;
    follower::wait_until(
        "rows written after the restart",
        Duration::from_secs(60),
        &home,
        addr,
        || {
            let home = home.clone();
            async move { follower::bookmark(&home).await > before }
        },
    )
    .await;

    follower.stop_all().await;
    drop(admin);
    child::kill(&mut leader).await;
}

/// A configured pin is compared before the password is proven: a login that
/// would fail anyway still reports the key, and a second configured key works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_factory_checks_the_pin_before_the_login() {
    let root = tempfile::tempdir().unwrap();
    let port_lease = child::free_addr();
    let addr = port_lease.addr;
    let mut leader = child::spawn_leader(&root.path().join("leader"), addr).await;
    let admin = child::connect_admin(&leader).await;
    wire::setup_leader(&admin).await;
    let right = admin.server_pub_key_pin();
    let mut wrong = right;
    wrong[0] ^= 1;
    let upstream = format!("tcp://{addr}");
    let pins = |keys: &[[u8; 32]]| -> shamir_server::config::UpstreamPins {
        let keys: Vec<String> = keys
            .iter()
            .map(|key| format!("\"{}\"", hex::encode(key)))
            .collect();
        serde_json::from_str(&format!("{{\"{addr}\":[{}]}}", keys.join(","))).unwrap()
    };

    let impostor = build_prod_factory(
        Some(child::REPLICATOR.to_string()),
        Some(ReplicatorPassword::from("not the password".to_string())),
        "localhost".to_string(),
        pins(&[wrong]),
    )
    .expect("replicator credentials resolve");
    let outcome = impostor(&subscription(&upstream)).hello("pin-check").await;
    assert!(
        matches!(outcome, Err(ReplError::UpstreamKeyMismatch { .. })),
        "{outcome:?}"
    );

    let rotating = factory(pins(&[wrong, right]))(&subscription(&upstream));
    let reply = source_hello_with_retry(rotating.as_ref(), "pin-rotation").await;
    assert!(matches!(reply, ReplResponse::Hello { .. }), "{reply:?}");

    drop(admin);
    child::kill(&mut leader).await;
}
