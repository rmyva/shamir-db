//! AUTH-KEY-IMPL lane 5 — a subscription bridge must die with its session.
//!
//! `BridgeLiveness` probes the `SessionStore` before every push: a bridge
//! whose session row is absent (revoked, kicked or ended by an account-epoch
//! change) or replaced (a reconnect) stops delivering events and exits,
//! releasing its registry slot. The probe is not session activity.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_db::access::Actor;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionPush};
use tokio::sync::mpsc;

use super::super::super::bridge::RequestActivationGate;
use super::super::super::bridge::{bridge_task_gated, BridgeLiveness, BridgeTask};
use super::super::super::registry::SubscriptionRegistry;
use super::quarantine_termination_tests::{bridge_database, write_user};

const TIMEOUT: Duration = Duration::from_secs(5);

fn fresh_session(user_id: [u8; 16], sid: [u8; 32]) -> Session {
    let mut session = Session::new(
        user_id,
        "alice".to_owned(),
        SessionPermissions::new(false, false, Vec::new()),
        TransportKind::Tcp,
        BindingMode::None,
        [0; 32],
        1_000,
    );
    session.session_id = sid;
    session
}

struct Sink(mpsc::Sender<SubscriptionPush>);

impl PushSink for Sink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).unwrap();
        let tx = &self.0;
        let mut retained = Some(envelope);
        Ok(Box::new(move || {
            let envelope = retained.take().ok_or(PushRejected)?;
            match tx.try_send(envelope) {
                Ok(()) => Ok(()),
                Err(err) => {
                    retained = Some(err.into_inner());
                    Err(PushRejected)
                }
            }
        }))
    }
}

/// Unit: the probe reports live while the session row exists and dead once
/// `SessionStore::remove` deletes it.
#[tokio::test]
async fn liveness_tracks_session_row() {
    let store = Arc::new(SessionStore::new());
    let sid = [9u8; 32];
    let row = store.insert(sid, fresh_session([1; 16], sid));

    let liveness = BridgeLiveness::new(Arc::clone(&store), &row);
    assert!(liveness.is_live(), "row present: session must be live");

    assert!(store.remove(&sid).is_some(), "remove must find the row");
    assert!(!liveness.is_live(), "row removed: session must be dead");
}

/// A reconnect re-admits the same session id as a new generation: the old
/// connection's probe ends, the new one's lives.
#[tokio::test]
async fn liveness_ends_when_the_session_generation_is_replaced() {
    let store = Arc::new(SessionStore::new());
    let sid = [11u8; 32];
    let first = store.insert(sid, fresh_session([1; 16], sid));
    let old = BridgeLiveness::new(Arc::clone(&store), &first);

    let second = store.insert(sid, fresh_session([1; 16], sid));
    let new = BridgeLiveness::new(Arc::clone(&store), &second);

    assert!(!old.is_live(), "the replaced generation must be dead");
    assert!(new.is_live(), "the new generation must be live");
    assert!(
        !BridgeLiveness::new(Arc::clone(&store), &first).is_live(),
        "a probe created after the replacement must start dead"
    );
}

/// Probing is not a request: it must not keep an idle session alive.
#[tokio::test]
async fn liveness_probe_does_not_count_as_activity() {
    let store = Arc::new(SessionStore::new());
    let sid = [12u8; 32];
    let row = store.insert(sid, fresh_session([1; 16], sid));
    let liveness = BridgeLiveness::new(Arc::clone(&store), &row);

    assert!(liveness.is_live());
    assert_eq!(row.last_activity_ns.load(Ordering::Relaxed), 1_000);
}

/// Bridge test: with a dead session from the start (no `SessionStore` row),
/// the bridge never delivers an `Event` push for a table write and exits,
/// releasing its registry slot.
#[tokio::test]
async fn bridge_with_dead_session_stops_delivery_and_exits() {
    let db = bridge_database().await;

    let store = Arc::new(SessionStore::new());
    let sid = [7u8; 32];
    let liveness = BridgeLiveness::new(Arc::clone(&store), &fresh_session([1; 16], sid));

    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    let ready_rx = registry
        .reserve_pending_ready(9)
        .expect("reserve pending slot");
    let (frames, mut observed) = mpsc::channel(32);
    let gate = Arc::new(RequestActivationGate::new());
    gate.release(true);
    let bridge = tokio::spawn(bridge_task_gated(
        BridgeTask {
            sub_id: 9,
            db: db.clone(),
            db_name: "app".to_owned(),
            sources: vec![SourceBuilder::table("users").build()],
            deliver: DeliverMode::Records,
            actor: Actor::System,
            push: Arc::new(Sink(frames)),
            from_version: None,
            initial: true, // run the snapshot path too
            policy: ExecPolicy::EMBEDDED,
            registry: registry.clone(),
            liveness: Some(liveness),
            declared: Vec::new(),
            incarnations: false,
        },
        gate,
    ));

    // The changefeed receiver is attached and the cut sampled only after the
    // bridge signals ready; wait for it before writing.
    tokio::time::timeout(TIMEOUT, ready_rx)
        .await
        .expect("bridge must signal ready")
        .expect("ready signal");

    // A write that would emit a journal event for the subscribed table.
    write_user(&db, "post").await;

    // The bridge must exit on its own liveness probe and release its slot.
    tokio::time::timeout(TIMEOUT, bridge)
        .await
        .expect("bridge must exit with a dead session")
        .expect("bridge task must not panic");
    assert_eq!(registry.count(), 0, "bridge slot must be released");

    // No event payload may have been pushed while the session was dead.
    while let Ok(frame) = observed.try_recv() {
        assert_ne!(
            frame.kind,
            PushKind::Event,
            "a dead session's bridge must not deliver events"
        );
    }
}

/// Bridge test: a live session that is removed after activation stops the
/// bridge before the next event is delivered.
#[tokio::test]
async fn bridge_stops_after_session_removal() {
    let db = bridge_database().await;

    let store = Arc::new(SessionStore::new());
    let sid = [8u8; 32];
    let row = store.insert(sid, fresh_session([2; 16], sid));

    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    let ready_rx = registry
        .reserve_pending_ready(10)
        .expect("reserve pending slot");
    let (frames, mut observed) = mpsc::channel(32);
    let gate = Arc::new(RequestActivationGate::new());
    gate.release(true);
    let bridge = tokio::spawn(bridge_task_gated(
        BridgeTask {
            sub_id: 10,
            db: db.clone(),
            db_name: "app".to_owned(),
            sources: vec![SourceBuilder::table("users").build()],
            deliver: DeliverMode::Records,
            actor: Actor::System,
            push: Arc::new(Sink(frames)),
            from_version: None,
            initial: false,
            policy: ExecPolicy::EMBEDDED,
            registry: registry.clone(),
            liveness: Some(BridgeLiveness::new(Arc::clone(&store), &row)),
            declared: Vec::new(),
            incarnations: false,
        },
        gate,
    ));

    // Wait for the attach before removing the session and writing.
    tokio::time::timeout(TIMEOUT, ready_rx)
        .await
        .expect("bridge must signal ready")
        .expect("ready signal");

    // Revoke the session, then write: the event must never be delivered.
    assert!(store.remove(&sid).is_some());
    write_user(&db, "after-revoke").await;

    tokio::time::timeout(TIMEOUT, bridge)
        .await
        .expect("bridge must exit after its session is removed")
        .expect("bridge task must not panic");
    assert_eq!(registry.count(), 0, "bridge slot must be released");

    while let Ok(frame) = observed.try_recv() {
        assert_ne!(
            frame.kind,
            PushKind::Event,
            "no event may follow the session removal"
        );
    }
}
