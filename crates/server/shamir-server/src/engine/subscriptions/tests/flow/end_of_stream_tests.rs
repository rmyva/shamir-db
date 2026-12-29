//! The end of a subscription waits for room in the sink and holds nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_db::access::Actor;
use shamir_db::engine::table::table_token_for;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::subscribe::DeliverMode;
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionPush};
use tokio::sync::mpsc;

use crate::subscriptions::bridge::bridge_task;
use crate::subscriptions::registry::SubscriptionRegistry;
use crate::subscriptions::tests::bridge::bridge_snapshot_cut_tests::{database, write};

const WATCHDOG: Duration = Duration::from_secs(120);

/// Refuses every reservation until `open`; tells the kind of each refused one.
struct ShutBudget {
    open: AtomicBool,
    refused: mpsc::UnboundedSender<PushKind>,
    taken: mpsc::UnboundedSender<SubscriptionPush>,
}

impl PushSink for ShutBudget {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).expect("valid push frame");
        if !self.open.load(Ordering::Acquire) {
            let _ = self.refused.send(envelope.kind);
            return Err(PushRejected);
        }
        let mut envelope = Some(envelope);
        Ok(Box::new(move || {
            let envelope = envelope.take().ok_or(PushRejected)?;
            self.taken.send(envelope).map_err(|_| PushRejected)
        }))
    }
}

async fn next<T>(channel: &mut mpsc::UnboundedReceiver<T>) -> T {
    tokio::time::timeout(WATCHDOG, channel.recv())
        .await
        .expect("message within the watchdog")
        .expect("sender alive")
}

// The snapshot of the first delivery is released before the wait. A repository
// that goes away during the wait does not take the reason with it, and the
// wait does not keep its stores.
#[tokio::test]
async fn slow_consumer_end_outlives_the_repo_and_holds_no_snapshot() {
    let db = database().await;
    write(db.clone(), "seed", true).await;
    let repo = db
        .get_db("test_db")
        .expect("db")
        .get_repo("main")
        .expect("repo");
    let tx_gate = repo.tx_gate().await.expect("tx gate");
    let store = repo
        .per_table_mvcc()
        .get_sync(&table_token_for("users"))
        .map(|store| Arc::downgrade(&store))
        .expect("store of the table");
    drop(repo);
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().expect("reserve");
    registry.reserve_pending(1);
    let (refused_tx, mut refused) = mpsc::unbounded_channel();
    let (taken_tx, mut taken) = mpsc::unbounded_channel();
    let sink = Arc::new(ShutBudget {
        open: AtomicBool::new(false),
        refused: refused_tx,
        taken: taken_tx,
    });
    let bridge = tokio::spawn(bridge_task(
        1,
        db.clone(),
        "test_db".to_owned(),
        vec![SourceBuilder::table("users").build()],
        DeliverMode::Records,
        Actor::System,
        sink.clone(),
        None,
        true,
        BatchLimits::default(),
        registry.clone(),
    ));

    assert_eq!(next(&mut refused).await, PushKind::Event);
    assert_eq!(next(&mut refused).await, PushKind::SlowConsumer);
    assert!(
        tx_gate.active_snapshots_empty(),
        "the wait must not pin a snapshot"
    );
    assert_eq!(registry.count(), 1, "the subscription still exists");

    drop(tx_gate);
    assert!(db.remove_repo("test_db", "main").await.expect("drop repo"));
    tokio::time::timeout(WATCHDOG, async {
        while store.strong_count() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the wait must not keep the store of a dropped table");
    while refused.try_recv().is_ok() {}
    assert_eq!(
        next(&mut refused).await,
        PushKind::SlowConsumer,
        "the reason is still offered after the repository is gone"
    );

    sink.open.store(true, Ordering::Release);
    let reason = next(&mut taken).await;
    assert_eq!((reason.kind, reason.seq), (PushKind::SlowConsumer, 0));
    let closed = next(&mut taken).await;
    assert_eq!((closed.kind, closed.seq), (PushKind::Closed, 1));
    tokio::time::timeout(WATCHDOG, bridge)
        .await
        .expect("bridge ends within the watchdog")
        .expect("bridge does not panic");
    assert!(taken.try_recv().is_err(), "nothing follows `closed`");
    assert_eq!(registry.count(), 0);
}
