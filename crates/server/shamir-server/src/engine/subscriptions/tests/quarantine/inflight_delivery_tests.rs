use std::sync::Arc;
use std::time::Duration;

use super::super::super::bridge::bridge_task;
use super::super::super::registry::SubscriptionRegistry;
use super::pausing_sink::PausingSink;
use super::quarantine_termination_tests::{bridge_database, quarantine, write_user};
use crate::subscriptions::tests::bridge::bridge_snapshot_cut_tests::{Hook, HOOK};
use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_db::access::Actor;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionPush};
use tokio::sync::mpsc;

struct RecordingSink(mpsc::Sender<SubscriptionPush>);

impl PushSink for RecordingSink {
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

#[tokio::test]
async fn event_page_read_before_flip_is_discarded_after_resume() {
    let db = tokio::time::timeout(Duration::from_secs(30), bridge_database())
        .await
        .expect("bridge_database timed out");
    tokio::time::timeout(Duration::from_secs(30), write_user(&db, "seed"))
        .await
        .expect("seed write_user timed out");
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(7);
    let (frames, mut observed) = mpsc::channel(32);
    let hook = Arc::new(Hook::new(3));
    let page_entered = hook.entered.notified();
    tokio::pin!(page_entered);
    page_entered.as_mut().enable();
    let db_task = db.clone();
    let hook_task = Arc::clone(&hook);
    let registry_task = Arc::clone(&registry);
    let bridge = tokio::spawn(async move {
        HOOK.scope(
            hook_task,
            bridge_task(
                7,
                db_task,
                "app".into(),
                vec![SourceBuilder::table("users").build()],
                DeliverMode::Records,
                Actor::System,
                Arc::new(RecordingSink(frames)),
                None,
                true,
                BatchLimits::default(),
                registry_task,
            ),
        )
        .await;
    });
    let first = tokio::time::timeout(Duration::from_secs(30), observed.recv())
        .await
        .expect("snapshot Event frame timed out")
        .unwrap();
    assert_eq!(first.kind, PushKind::Event);
    let ready = tokio::time::timeout(Duration::from_secs(30), observed.recv())
        .await
        .expect("Ready frame timed out")
        .unwrap();
    assert_eq!(ready.kind, PushKind::Ready);
    tokio::time::timeout(Duration::from_secs(30), write_user(&db, "paused-page"))
        .await
        .expect("paused-page write_user timed out");
    tokio::time::timeout(Duration::from_secs(30), page_entered.as_mut())
        .await
        .expect("page hook entry timed out");
    tokio::time::timeout(Duration::from_secs(30), quarantine(&db))
        .await
        .expect("quarantine setup timed out");
    hook.release.notify_one();
    let closed = tokio::time::timeout(Duration::from_secs(30), observed.recv())
        .await
        .expect("Closed frame timed out")
        .unwrap();
    assert_eq!(closed.kind, PushKind::Closed);
    assert!(observed.try_recv().is_err());
    tokio::time::timeout(Duration::from_secs(30), bridge)
        .await
        .expect("bridge task exit timed out")
        .unwrap();
    assert_eq!(registry.count(), 0);
}

#[tokio::test]
async fn bridge_is_revoked_while_event_retries_backpressure() {
    let db = tokio::time::timeout(Duration::from_secs(30), bridge_database())
        .await
        .expect("bridge_database timed out");
    tokio::time::timeout(Duration::from_secs(30), write_user(&db, "seed"))
        .await
        .expect("seed write_user timed out");
    let (frames, mut observed) = mpsc::channel(32);
    // Real ledger for the retained retry: the blocked event keeps its
    // reservation while the sink refuses; the gate closing (quarantine)
    // must leave it empty again.
    let budget = crate::byte_budget::ByteBudget::new(Some(1 << 20));
    let ledger_session = [0x71u8; 32];
    let sink = PausingSink::with_budget(frames, budget, ledger_session);
    let entered = sink.entered.notified();
    tokio::pin!(entered);
    entered.as_mut().enable();
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(8);
    let bridge_registry = Arc::clone(&registry);
    let bridge = tokio::spawn(bridge_task(
        8,
        db.clone(),
        "app".into(),
        vec![SourceBuilder::table("users").build()],
        DeliverMode::Records,
        Actor::System,
        sink.clone(),
        None,
        true,
        BatchLimits::default(),
        bridge_registry,
    ));
    let first = tokio::time::timeout(Duration::from_secs(30), observed.recv())
        .await
        .expect("snapshot Event frame timed out")
        .unwrap();
    assert_eq!(first.kind, PushKind::Event);
    let ready = tokio::time::timeout(Duration::from_secs(30), observed.recv())
        .await
        .expect("Ready frame timed out")
        .unwrap();
    assert_eq!(ready.kind, PushKind::Ready);
    tokio::time::timeout(Duration::from_secs(30), write_user(&db, "blocked-event"))
        .await
        .expect("blocked-event write_user timed out");
    tokio::time::timeout(Duration::from_secs(30), entered.as_mut())
        .await
        .expect("backpressure hook entry timed out");
    assert!(
        sink.used() > 0,
        "the refused event keeps its reservation while retrying"
    );
    tokio::time::timeout(Duration::from_secs(30), quarantine(&db))
        .await
        .expect("quarantine setup timed out");
    sink.allow_after_revoke
        .store(true, std::sync::atomic::Ordering::Release);
    let closed = tokio::time::timeout(Duration::from_secs(30), observed.recv())
        .await
        .expect("Closed frame timed out")
        .unwrap();
    assert_eq!(closed.kind, PushKind::Closed);
    assert!(observed.try_recv().is_err());
    tokio::time::timeout(Duration::from_secs(30), bridge)
        .await
        .expect("bridge task exit timed out")
        .unwrap();
    assert_eq!(registry.count(), 0);
    assert_eq!(
        sink.used(),
        0,
        "the gate closing releases the retained reservation"
    );
}

#[tokio::test]
async fn materialized_snapshot_read_cannot_deliver_after_flip() {
    let db = bridge_database().await;
    write_user(&db, "snapshot-seed").await;
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(9);
    let (frames, mut observed) = mpsc::channel(16);
    let hook = Arc::new(Hook::new(4));
    let snapshot_entered = hook.entered.notified();
    tokio::pin!(snapshot_entered);
    snapshot_entered.as_mut().enable();
    let hook_task = Arc::clone(&hook);
    let db_task = db.clone();
    let registry_task = Arc::clone(&registry);
    let bridge = tokio::spawn(async move {
        HOOK.scope(
            hook_task,
            bridge_task(
                9,
                db_task,
                "app".into(),
                vec![SourceBuilder::table("users").build()],
                DeliverMode::Records,
                Actor::System,
                Arc::new(RecordingSink(frames)),
                None,
                true,
                BatchLimits::default(),
                registry_task,
            ),
        )
        .await;
    });
    snapshot_entered.await;
    quarantine(&db).await;
    hook.release.notify_one();
    assert_eq!(observed.recv().await.unwrap().kind, PushKind::Closed);
    assert!(observed.try_recv().is_err());
    bridge.await.unwrap();
    assert_eq!(registry.count(), 0);
}
