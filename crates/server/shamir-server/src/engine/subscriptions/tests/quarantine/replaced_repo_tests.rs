//! A live bridge ends with `unknown_table` when the name of a repository or
//! source table it delivers under leads nowhere or to another table (a drop, a
//! rename), after the changes made before a table's drop, and with
//! `dictionary_mismatch` when another repository instance takes the name. A
//! subscriber who is not a superuser gets nothing of a table that left its
//! name, nor of another table under it.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::Query;
use shamir_query_types::admin::PurgeScope;
use shamir_query_types::batch::{BatchLimits, ExecPolicy, SubBatchOp};
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscribe::source::SubscriptionSource;
use shamir_query_types::subscription_wire::{
    decode_push, decode_subscription_data, PushKind, SubscriptionData, SubscriptionPush,
    SubscriptionRecord,
};
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::write::DVal;
use shamir_query_types::TableRef;
use shamir_tunables::instance_defaults::SLOW_CONSUMER_THRESHOLD;
use shamir_types::types::record_id::RecordId;
use tokio::sync::mpsc;

use super::super::super::bridge::{
    bridge_task, bridge_task_gated, BridgeTask, RequestActivationGate,
};
use super::super::super::registry::SubscriptionRegistry;
use super::quarantine_termination_tests::{bridge_database, write_row, write_user};

const WAIT: Duration = Duration::from_secs(5);

struct Frames(mpsc::Sender<SubscriptionPush>);

impl PushSink for Frames {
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

/// Rejects the FIRST gap frame once, then accepts everything — a slow
/// consumer's transient backpressure.
struct RejectFirstGap(
    mpsc::Sender<SubscriptionPush>,
    std::sync::atomic::AtomicBool,
);

impl PushSink for RejectFirstGap {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let decoded = decode_push(&frame).unwrap();
        let tx = &self.0;
        let first_gap_seen = &self.1;
        let mut retained = Some(decoded);
        Ok(Box::new(move || {
            let decoded = retained.take().ok_or(PushRejected)?;
            let first_gap = decoded.kind == PushKind::Gap
                && !first_gap_seen.swap(true, std::sync::atomic::Ordering::SeqCst);
            if first_gap {
                retained = Some(decoded);
                return Err(PushRejected);
            }
            match tx.try_send(decoded) {
                Ok(()) => Ok(()),
                Err(err) => {
                    retained = Some(err.into_inner());
                    Err(PushRejected)
                }
            }
        }))
    }
}

async fn next(frames: &mut mpsc::Receiver<SubscriptionPush>) -> SubscriptionPush {
    tokio::time::timeout(WAIT, frames.recv())
        .await
        .expect("frame within bound")
        .expect("sender alive")
}

/// Start a bridge on `app.main.users` and wait for its `Ready`.
async fn live_bridge(db: &Arc<ShamirDb>, deliver: DeliverMode) -> mpsc::Receiver<SubscriptionPush> {
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(7);
    let (sender, mut frames) = mpsc::channel(32);
    tokio::spawn(bridge_task(
        7,
        db.clone(),
        "app".to_owned(),
        vec![SourceBuilder::table("users").build()],
        deliver,
        Actor::System,
        Arc::new(Frames(sender)),
        None,
        true,
        BatchLimits::default(),
        registry,
    ));
    while next(&mut frames).await.kind != PushKind::Ready {}
    frames
}

struct ControlledPush {
    attempts: mpsc::UnboundedSender<(SubscriptionPush, bool)>,
    reject_events: bool,
    reject_closed_forever: bool,
}

impl PushSink for ControlledPush {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let envelope = decode_push(&frame).expect("valid push frame");
        let attempts = &self.attempts;
        let reject_events = self.reject_events;
        let reject_closed_forever = self.reject_closed_forever;
        let mut retained = Some(envelope);
        let mut first_call = true;
        Ok(Box::new(move || {
            let envelope = retained.as_ref().ok_or(PushRejected)?.clone();
            let reject = (reject_closed_forever && envelope.kind == PushKind::Closed)
                || (reject_events && envelope.kind == PushKind::Event)
                || (envelope.kind != PushKind::Ready && std::mem::replace(&mut first_call, false));
            attempts
                .send((envelope, !reject))
                .expect("attempt receiver stays alive");
            if reject {
                Err(PushRejected)
            } else {
                retained.take().ok_or(PushRejected)?;
                Ok(())
            }
        }))
    }
}

async fn next_attempt(
    attempts: &mut mpsc::UnboundedReceiver<(SubscriptionPush, bool)>,
) -> (SubscriptionPush, bool) {
    tokio::time::timeout(Duration::from_secs(120), attempts.recv())
        .await
        .expect("attempt within watchdog")
        .expect("attempt channel alive")
}

async fn assert_quarantine_backpressure(db: &Arc<ShamirDb>, reject_events: bool) {
    let registry = Arc::new(SubscriptionRegistry::new());
    // Construct this bridge directly: each sink attempt is observed before the
    // bridge can proceed, including retries that never reach the frame channel.
    registry.try_reserve().expect("reserve bridge slot");
    registry.reserve_pending(7);
    let (attempt_tx, mut attempts) = mpsc::unbounded_channel();
    let push = Arc::new(ControlledPush {
        attempts: attempt_tx,
        reject_events,
        reject_closed_forever: false,
    });
    let bridge = tokio::spawn(bridge_task(
        7,
        db.clone(),
        "app".to_owned(),
        vec![SourceBuilder::table("users").build()],
        DeliverMode::Records,
        Actor::System,
        push,
        None,
        true,
        BatchLimits::default(),
        registry.clone(),
    ));
    registry.attach_handle(7, bridge);
    loop {
        let (ready, accepted) = next_attempt(&mut attempts).await;
        if ready.kind == PushKind::Ready && accepted {
            break;
        }
    }

    if reject_events {
        write_user(db, "blocked").await;
    } else {
        assert!(db
            .drop_table("app", "main", "users")
            .await
            .expect("drop table"));
    }

    if reject_events {
        for _ in 0..SLOW_CONSUMER_THRESHOLD {
            let (event, accepted) = next_attempt(&mut attempts).await;
            assert_eq!(event.kind, PushKind::Event);
            assert!(!accepted, "every slow-consumer event attempt is rejected");
        }
    }

    let (reason_rejected, accepted) = next_attempt(&mut attempts).await;
    assert_eq!(
        reason_rejected.kind,
        if reject_events {
            PushKind::SlowConsumer
        } else {
            PushKind::Event
        }
    );
    assert!(!accepted, "first call for termination reason is rejected");
    let (reason, accepted) = next_attempt(&mut attempts).await;
    assert!(accepted, "second call for termination reason is accepted");
    assert_eq!(reason, reason_rejected, "retry retains identical reason");
    if reject_events {
        assert_eq!(reason.kind, PushKind::SlowConsumer);
    } else {
        assert_eq!(reason.kind, PushKind::Event);
        let data = decode_subscription_data(reason.data.as_deref().expect("reason data"))
            .expect("decode reason");
        let SubscriptionData::ReactiveError(error) = data else {
            panic!("expected reactive error")
        };
        assert_eq!(error.error.code, WireFaultCode::UnknownTable);
    }

    let (closed_rejected, accepted) = next_attempt(&mut attempts).await;
    assert_eq!(closed_rejected.kind, PushKind::Closed);
    assert!(!accepted, "first Closed attempt is rejected");
    let (closed, accepted) = next_attempt(&mut attempts).await;
    assert!(accepted, "second Closed attempt is accepted");
    assert_eq!(
        closed, closed_rejected,
        "Closed retry retains identical frame"
    );
    assert_eq!(closed.seq, reason.seq + 1);
    assert!(
        tokio::time::timeout(Duration::from_secs(120), attempts.recv())
            .await
            .expect("sink EOF within watchdog")
            .is_none(),
        "sink dropped after completion"
    );
    assert_eq!(registry.count(), 0);
}

#[tokio::test]
async fn replaced_repo_reason_and_closed_survive_event_backpressure() {
    let db = bridge_database().await;
    assert_quarantine_backpressure(&db, false).await;
}

#[tokio::test]
async fn slow_consumer_reason_and_closed_survive_event_backpressure() {
    let db = bridge_database().await;
    assert_quarantine_backpressure(&db, true).await;
}

#[tokio::test]
async fn registry_remove_cancels_blocked_closed_retry() {
    cancel_blocked_closed(false).await;
}

#[tokio::test]
async fn registry_close_all_cancels_blocked_closed_retry() {
    cancel_blocked_closed(true).await;
}

async fn cancel_blocked_closed(close_all: bool) {
    let db = bridge_database().await;
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().expect("reserve bridge slot");
    registry.reserve_pending(7);
    let (attempt_tx, mut attempts) = mpsc::unbounded_channel();
    let push = Arc::new(ControlledPush {
        attempts: attempt_tx,
        reject_events: false,
        reject_closed_forever: true,
    });
    let bridge = tokio::spawn(bridge_task(
        7,
        db.clone(),
        "app".to_owned(),
        vec![SourceBuilder::table("users").build()],
        DeliverMode::Records,
        Actor::System,
        push,
        None,
        true,
        BatchLimits::default(),
        registry.clone(),
    ));
    registry.attach_handle(7, bridge);
    loop {
        let (frame, accepted) = next_attempt(&mut attempts).await;
        if frame.kind == PushKind::Ready && accepted {
            break;
        }
    }
    assert!(db
        .drop_table("app", "main", "users")
        .await
        .expect("drop table"));
    let mut rejected_closed = 0;
    while rejected_closed < 2 {
        let (frame, accepted) = next_attempt(&mut attempts).await;
        if frame.kind == PushKind::Closed && !accepted {
            rejected_closed += 1;
        }
    }
    assert_eq!(registry.count(), 1);
    if close_all {
        registry.close_all();
    } else {
        registry.remove(7);
    }
    let mut accepted_closed = false;
    while let Some((frame, accepted)) =
        tokio::time::timeout(Duration::from_secs(120), attempts.recv())
            .await
            .expect("cancellation drain within watchdog")
    {
        accepted_closed |= frame.kind == PushKind::Closed && accepted;
    }
    assert!(!accepted_closed, "cancellation must not accept Closed");
    assert_eq!(registry.count(), 0);
}

/// Drop `app.<repo>` and create it again under the same name.
async fn replace(db: &ShamirDb, repo: &str, table: &str) {
    assert!(db.remove_repo("app", repo).await.expect("drop repo"));
    let config =
        RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table));
    db.add_repo_as("app", config, Actor::User(principal64([0xAB; 16])))
        .await
        .expect("add repo");
}

async fn assert_ends_with(frames: &mut mpsc::Receiver<SubscriptionPush>, code: WireFaultCode) {
    let reason = next(frames).await;
    assert_eq!(reason.kind, PushKind::Event);
    let data = decode_subscription_data(reason.data.as_deref().expect("reason data"))
        .expect("subscription data");
    let SubscriptionData::ReactiveError(error) = data else {
        panic!("expected the refusal before Closed, got {data:?}");
    };
    assert_eq!(error.error.code, code);
    assert_eq!(next(frames).await.kind, PushKind::Closed);
}

#[tokio::test]
async fn a_dropped_and_recreated_source_repository_ends_the_stream_at_the_drop() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    replace(&db, "main", "users").await;
    write_user(&db, "after").await;

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

#[tokio::test]
async fn a_dropped_reactive_target_ends_the_stream_with_its_reason() {
    let db = bridge_database().await;
    let config =
        RepoConfig::new("side", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo_as("app", config, Actor::User(principal64([0xAB; 16])))
        .await
        .expect("add repo");
    db.set_resource_meta(&ResourcePath::store("app", "side"), &ResourceMeta::open())
        .await
        .expect("open side repo");
    let mut reactive = Batch::new();
    reactive.query(
        "q",
        Query::with_repo("side", "items").build().expect("query"),
    );
    let deliver = DeliverMode::Batch(SubBatchOp {
        batch: reactive.build(),
        bind: Default::default(),
    });
    let mut frames = live_bridge(&db, deliver).await;

    replace(&db, "side", "items").await;

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

#[tokio::test]
async fn another_repository_instance_under_the_name_is_a_dictionary_mismatch() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.get_db("app")
        .expect("database")
        .add_repo(config)
        .await
        .expect("install over the repository");

    assert_ends_with(&mut frames, WireFaultCode::DictionaryMismatch).await;
}

#[tokio::test]
async fn a_dropped_source_repository_ends_the_stream_with_unknown_table() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    assert!(db.remove_repo("app", "main").await.expect("drop repo"));

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

#[tokio::test]
async fn a_dropped_database_ends_the_stream_with_unknown_table() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    assert!(db.remove_db("app").await.expect("drop database"));

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

// Nothing is written after the drop: without the removal signal the stream
// stays silent and `next` times out.
#[tokio::test]
async fn a_dropped_source_table_ends_the_stream_after_its_changes() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    write_user(&db, "before").await;
    assert!(db
        .drop_table("app", "main", "users")
        .await
        .expect("drop table"));

    assert_eq!(user_id(&next(&mut frames).await), "before");
    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

#[tokio::test]
async fn a_renamed_source_table_ends_the_stream() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    db.rename_table("app", "main", "users", "people")
        .await
        .expect("rename table");

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

// A journal resume of a table that is dropped while it runs: the rows of the
// table and of the one before it under the name arrive, with their values.
#[tokio::test]
async fn a_resume_delivers_what_the_dropped_table_wrote_before_ending() {
    let db = bridge_database().await;
    write_user(&db, "first").await;
    assert!(db
        .drop_table("app", "main", "users")
        .await
        .expect("drop table"));
    let owner = Actor::User(principal64([0xAB; 16]));
    db.add_table_as("app", "main", "users", false, owner)
        .await
        .expect("create table");
    db.set_resource_meta(
        &ResourcePath::table("app", "main", "users"),
        &ResourceMeta::open(),
    )
    .await
    .expect("open the new table");
    write_user(&db, "second").await;

    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    let ready = registry.reserve_pending_ready(9).expect("reserved");
    let (sender, mut frames) = mpsc::channel(32);
    let gate = Arc::new(RequestActivationGate::new());
    tokio::spawn(bridge_task_gated(
        BridgeTask {
            sub_id: 9,
            db: db.clone(),
            db_name: "app".to_owned(),
            sources: vec![SourceBuilder::table("users").build()],
            deliver: DeliverMode::Records,
            actor: Actor::System,
            push: Arc::new(Frames(sender)),
            from_version: Some(1),
            initial: false,
            policy: ExecPolicy::EMBEDDED,
            registry,
            liveness: None,
            declared: Vec::new(),
            incarnations: false,
        },
        Arc::clone(&gate),
    ));
    tokio::time::timeout(WAIT, ready)
        .await
        .expect("attached in time")
        .expect("attached");

    assert!(db
        .drop_table("app", "main", "users")
        .await
        .expect("drop table"));
    gate.release(true);

    assert_eq!(user_id(&next(&mut frames).await), "first");
    assert_eq!(user_id(&next(&mut frames).await), "second");
    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

// Without the table check the stream delivers the new table's row under the
// old subscription.
#[tokio::test]
async fn a_replaced_source_table_ends_the_stream_with_its_reason() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    assert!(db
        .drop_table("app", "main", "users")
        .await
        .expect("drop table"));
    let owner = Actor::User(principal64([0xAB; 16]));
    db.add_table_as("app", "main", "users", false, owner)
        .await
        .expect("create table");
    db.set_resource_meta(
        &ResourcePath::table("app", "main", "users"),
        &ResourceMeta::open(),
    )
    .await
    .expect("open the new table");
    write_user(&db, "after").await;

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

fn record(push: &SubscriptionPush) -> SubscriptionRecord {
    assert_eq!(push.kind, PushKind::Event);
    let data = decode_subscription_data(push.data.as_deref().expect("data")).expect("data");
    let SubscriptionData::Records(record) = data else {
        panic!("expected a record change, got {data:?}");
    };
    record
}

/// The one string member of a `write_user` row: its `_id`.
fn user_id(push: &SubscriptionPush) -> String {
    let Some(DVal::Map(members)) = record(push).value else {
        panic!("a put carries its record");
    };
    members
        .values()
        .find_map(|member| match member {
            DVal::String(id) => Some(id.clone()),
            _ => None,
        })
        .expect("the row has its `_id`")
}

fn record_incarnation(push: &SubscriptionPush) -> Option<[u8; 16]> {
    record(push).incarnation
}

#[tokio::test]
async fn a_subscriber_that_asks_is_told_the_table_incarnation() {
    let db = bridge_database().await;
    write_user(&db, "before").await;
    let users = db
        .get_db("app")
        .and_then(|database| database.get_repo("main"))
        .and_then(|repo| repo.core().table_incarnation("users"))
        .expect("the table has an incarnation")
        .0;
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(8);
    let (sender, mut frames) = mpsc::channel(32);
    let gate = Arc::new(RequestActivationGate::new());
    gate.release(true);
    tokio::spawn(bridge_task_gated(
        BridgeTask {
            sub_id: 8,
            db: db.clone(),
            db_name: "app".to_owned(),
            sources: vec![SourceBuilder::table("users").build()],
            deliver: DeliverMode::Records,
            actor: Actor::System,
            push: Arc::new(Frames(sender)),
            from_version: None,
            initial: true,
            policy: ExecPolicy::EMBEDDED,
            registry,
            liveness: None,
            declared: Vec::new(),
            incarnations: true,
        },
        gate,
    ));

    assert_eq!(record_incarnation(&next(&mut frames).await), Some(users));
    assert_eq!(next(&mut frames).await.kind, PushKind::Ready);
    write_user(&db, "after").await;
    assert_eq!(record_incarnation(&next(&mut frames).await), Some(users));
}

fn reader() -> Actor {
    Actor::User(principal64([0xB0; 16]))
}

/// A resume from version 1 of `sources` as `actor`, attached and parked before
/// its first delivery until the returned gate is released.
async fn parked_resume(
    db: &Arc<ShamirDb>,
    actor: Actor,
    sources: Vec<SubscriptionSource>,
) -> (mpsc::Receiver<SubscriptionPush>, Arc<RequestActivationGate>) {
    parked_resume_from(db, actor, sources, 1).await
}

/// [`parked_resume`] with an explicit `from_version`.
async fn parked_resume_from(
    db: &Arc<ShamirDb>,
    actor: Actor,
    sources: Vec<SubscriptionSource>,
    from_version: u64,
) -> (mpsc::Receiver<SubscriptionPush>, Arc<RequestActivationGate>) {
    let (sender, frames) = mpsc::channel(32);
    let sink = Arc::new(Frames(sender));
    let gate = parked_resume_sink(db, actor, sources, from_version, sink).await;
    (frames, gate)
}

/// [`parked_resume_from`] with a caller-supplied push sink (a flaky one, to
/// exercise retries).
async fn parked_resume_sink(
    db: &Arc<ShamirDb>,
    actor: Actor,
    sources: Vec<SubscriptionSource>,
    from_version: u64,
    push: Arc<dyn PushSink>,
) -> Arc<RequestActivationGate> {
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    let ready = registry.reserve_pending_ready(11).expect("reserved");
    let gate = Arc::new(RequestActivationGate::new());
    tokio::spawn(bridge_task_gated(
        BridgeTask {
            sub_id: 11,
            db: db.clone(),
            db_name: "app".to_owned(),
            sources,
            deliver: DeliverMode::Records,
            actor,
            push,
            from_version: Some(from_version),
            initial: false,
            policy: ExecPolicy::EMBEDDED,
            registry,
            liveness: None,
            declared: Vec::new(),
            incarnations: false,
        },
        Arc::clone(&gate),
    ));
    tokio::time::timeout(WAIT, ready)
        .await
        .expect("attached in time")
        .expect("attached");
    gate
}

async fn drop_users(db: &ShamirDb) {
    assert!(db
        .drop_table("app", "main", "users")
        .await
        .expect("drop table"));
}

#[tokio::test]
async fn a_reader_is_given_the_changes_of_the_table_under_the_name() {
    let db = bridge_database().await;
    write_user(&db, "first").await;
    let sources = vec![SourceBuilder::table("users").build()];
    let (mut frames, gate) = parked_resume(&db, reader(), sources).await;
    gate.release(true);

    assert_eq!(user_id(&next(&mut frames).await), "first");
}

// A purged deleted row is no event for a restricted reader: one gap AT the
// purge watermark (not a fail-closed guess), then Closed. Without the marker
// the journal replay would hand the reader the body of the erased row. A
// resume after the watermark is unaffected, and an unrestricted (System)
// subscriber still receives the row's own journal event.
#[tokio::test]
async fn a_purged_deleted_row_is_a_gap_not_an_event_for_a_reader() {
    let db = bridge_database().await;
    let id = write_user(&db, "marked").await;
    let table = db
        .get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo")
        .get_table("users")
        .await
        .expect("table");
    assert!(table
        .delete(RecordId::try_from_bytes(&id).expect("record id"))
        .await
        .expect("delete"));

    let mut b = Batch::new();
    b.id(3);
    b.purge_history(
        "ph",
        ddl::purge_history("users", PurgeScope::OlderThanAge { age_secs: 0 })
            .hmac("dummy")
            .build()
            .expect("build PurgeHistory"),
    );
    db.execute_as(Actor::System, "app", &b.build())
        .await
        .expect("purge");
    let cutoff = db
        .get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo")
        .current_commit_version()
        .await
        .expect("commit version");
    write_user(&db, "newer").await;

    let sources = vec![SourceBuilder::table("users").build()];
    let (mut frames, gate) = parked_resume(&db, reader(), sources).await;
    gate.release(true);
    let gap = next(&mut frames).await;
    assert_eq!(gap.kind, PushKind::Gap);
    assert!(gap.data.is_none());
    // The gap sits exactly at the purge watermark, not at a guessed version.
    assert_eq!(gap.gap_at, Some(cutoff));
    // The stream then ends: Closed, or the sender closes — no event leaks.
    let tail = tokio::time::timeout(WAIT, frames.recv())
        .await
        .expect("no hang");
    assert!(
        tail.as_ref().is_none_or(|p| p.kind == PushKind::Closed),
        "expected Closed or a closed channel after the gap, got {tail:?}"
    );

    // A resume after the watermark never meets the purged versions.
    let sources = vec![SourceBuilder::table("users").build()];
    let (mut frames, gate) = parked_resume_from(
        &db,
        reader(),
        sources,
        gap.gap_at.expect("gap position") + 1,
    )
    .await;
    gate.release(true);
    assert_eq!(user_id(&next(&mut frames).await), "newer");

    let sources = vec![SourceBuilder::table("users").build()];
    let (mut frames, gate) = parked_resume(&db, Actor::System, sources).await;
    gate.release(true);
    assert_eq!(user_id(&next(&mut frames).await), "marked");
}

// The purged-history gap is a required frame: a sink that rejects it once is
// retried until it lands, and the sequence advanced exactly once for the one
// gap. The old `try_push` swallowed the rejection — the gap was lost, the
// reader left with no signal and no end.
#[tokio::test]
async fn a_rejected_purge_gap_is_retried_and_the_stream_advances_and_closes() {
    let db = bridge_database().await;
    let id = write_user(&db, "marked").await;
    let table = db
        .get_db("app")
        .expect("database")
        .get_repo("main")
        .expect("repo")
        .get_table("users")
        .await
        .expect("table");
    assert!(table
        .delete(RecordId::try_from_bytes(&id).expect("record id"))
        .await
        .expect("delete"));
    let mut b = Batch::new();
    b.id(3);
    b.purge_history(
        "ph",
        ddl::purge_history("users", PurgeScope::OlderThanAge { age_secs: 0 })
            .hmac("dummy")
            .build()
            .expect("build PurgeHistory"),
    );
    db.execute_as(Actor::System, "app", &b.build())
        .await
        .expect("purge");

    let (sender, mut frames) = mpsc::channel(32);
    let sink = Arc::new(RejectFirstGap(
        sender,
        std::sync::atomic::AtomicBool::new(false),
    ));
    let sources = vec![SourceBuilder::table("users").build()];
    let gate = parked_resume_sink(&db, reader(), sources, 1, sink).await;
    gate.release(true);

    // The rejected gap was retried and delivered, as the first frame, with
    // the stream's first sequence number.
    let gap = next(&mut frames).await;
    assert_eq!(gap.kind, PushKind::Gap);
    assert_eq!(gap.seq, 0);
    // Then the stream ends with Closed at the next sequence number.
    let closed = next(&mut frames).await;
    assert_eq!(closed.kind, PushKind::Closed);
    assert_eq!(closed.seq, gap.seq + 1);
}

// A dropped table has no record, and an absent one reads as open: without the
// identity check the rows written after the revocation are delivered.
#[tokio::test]
async fn a_revoked_reader_gets_nothing_of_the_table_once_it_is_dropped() {
    let db = bridge_database().await;
    write_user(&db, "before").await;
    let sources = vec![SourceBuilder::table("users").build()];
    let (mut frames, gate) = parked_resume(&db, reader(), sources).await;

    db.set_resource_meta(
        &ResourcePath::table("app", "main", "users"),
        &ResourceMeta {
            owner: Actor::User(principal64([0xAB; 16])),
            group: None,
            mode: 0o700,
        },
    )
    .await
    .expect("revoke");
    write_user(&db, "after").await;
    drop_users(&db).await;
    gate.release(true);

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

// The name is open to the reader now; the rows of the table that held it before
// are not the reader's to see.
#[tokio::test]
async fn a_resume_on_a_recreated_table_ends_before_the_earlier_tables_rows() {
    let db = bridge_database().await;
    write_user(&db, "first").await;
    drop_users(&db).await;
    let owner = Actor::User(principal64([0xAB; 16]));
    db.add_table_as("app", "main", "users", false, owner)
        .await
        .expect("create table");
    db.set_resource_meta(
        &ResourcePath::table("app", "main", "users"),
        &ResourceMeta::open(),
    )
    .await
    .expect("open the new table");
    write_user(&db, "second").await;
    let sources = vec![SourceBuilder::table("users").build()];
    let (mut frames, gate) = parked_resume(&db, reader(), sources).await;
    gate.release(true);

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

// The other repository is drained to the drop: with no cut of its own the
// stream never ends here.
#[tokio::test]
async fn a_dropped_table_leaves_the_other_repository_its_changes() {
    let db = bridge_database().await;
    let config =
        RepoConfig::new("side", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo_as("app", config, Actor::User(principal64([0xAB; 16])))
        .await
        .expect("add repo");
    for path in [
        ResourcePath::store("app", "side"),
        ResourcePath::table("app", "side", "items"),
    ] {
        db.set_resource_meta(&path, &ResourceMeta::open())
            .await
            .expect("open the side table");
    }
    write_user(&db, "withheld").await;
    write_row(&db, "side", "items", "kept").await;
    let sources = vec![
        SourceBuilder::table("users").build(),
        SourceBuilder::table(TableRef::with_repo("side", "items")).build(),
    ];
    let (mut frames, gate) = parked_resume(&db, reader(), sources).await;

    drop_users(&db).await;
    gate.release(true);

    assert_eq!(user_id(&next(&mut frames).await), "kept");
    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

// A journal gap reported by the SECOND repo routes through that repo's own
// delivery gate: the rejected gap is retried, carries seq 0, and the stream
// ends with Closed at the next sequence number — no event leaks through the
// known-dropped range.
#[tokio::test]
async fn second_repo_journal_gap_retries_then_closes() {
    let db = bridge_database().await;
    let config =
        RepoConfig::new("side", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo_as("app", config, Actor::User(principal64([0xAB; 16])))
        .await
        .unwrap();
    write_row(&db, "side", "items", "kept").await;
    db.get_db("app")
        .unwrap()
        .get_repo("side")
        .unwrap()
        .core()
        .record_pending_changefeed_gap(1);
    let sources = vec![
        SourceBuilder::table("users").build(),
        SourceBuilder::table(TableRef::with_repo("side", "items")).build(),
    ];
    let (sender, mut frames) = mpsc::channel(32);
    let sink = Arc::new(RejectFirstGap(
        sender,
        std::sync::atomic::AtomicBool::new(false),
    ));
    let gate = parked_resume_sink(&db, Actor::System, sources, 1, sink).await;
    gate.release(true);
    let gap = next(&mut frames).await;
    assert_eq!(gap.kind, PushKind::Gap);
    assert_eq!(gap.gap_at, Some(1));
    assert_eq!(gap.seq, 0);
    assert!(gap.data.is_none());
    let closed = next(&mut frames).await;
    assert_eq!(closed.kind, PushKind::Closed);
    assert_eq!(closed.seq, 1);
}
