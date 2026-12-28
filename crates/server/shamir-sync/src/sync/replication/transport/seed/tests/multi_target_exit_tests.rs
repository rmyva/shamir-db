//! Round-6 item 4 — multi-target exit: REFERENCE-COUNTED teardown. All
//! target loops of one start share ONE lease; only the LAST exiting loop —
//! the only one guaranteed that no sibling still holds an apply read guard
//! (all loops have returned) — invalidates the lease and removes the handle.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::poll;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{repl_scope, replication_profile, subscription};
use shamir_query_builder::doc;
use shamir_query_builder::write::Insert;
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_query_types::wire::repl::ReplResponse;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::test_support::field_scope;
use crate::replication::follower_loop::ApplyParkHook;
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;
use crate::replication::supervisor::{ReplSourceFactory, Subscription, SubscriptionSupervisor};

use super::super::terminal::clear_stopped_note;
use super::lease_gate_tests::{build_db, sub_generation, write_rows};

/// Two-stream profile `prof_ab` (pull `app/main` + `app/other`) + ACTIVE
/// subscription `sub_a` bound to it — the row's durable binding covers BOTH
/// destinations, so `start_subscription` spawns two loops under one lease.
async fn create_two_target_subscription(follower: &ShamirDb) {
    let mut b = Batch::new();
    b.id(1);
    b.op(
        "cp",
        replication_profile("prof_ab")
            .stream(
                repl_scope("app").repo("main").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            )
            .stream(
                repl_scope("app").repo("other").build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            ),
    );
    b.op(
        "cs",
        subscription("sub_a", "tcp://leader:9000", "pub_a", "prof_ab"),
    );
    follower
        .execute("app", &b.try_build().expect("batch request encoding"))
        .await
        .expect("create two-target subscription");
}

/// Write `n` rows into `app/other/items` on the leader (the `other` loop's
/// first pull must carry events, or it never reaches the apply park).
async fn write_other_rows(leader: &ShamirDb, base: usize, n: usize) {
    let owner =
        shamir_db::access::Actor::User(shamir_db::access::principal64_from_username("alice"));
    for i in base..(base + n) {
        let mut batch = Batch::named("ins");
        batch.id(1);
        batch.transactional();
        let (resolver, scope) = field_scope(leader, "app", "other", &["id", "v"]).await;
        batch.scopes([scope]);
        batch
            .try_insert(
                "i",
                Insert::with_repo("other", "items").row(doc! {
                    "id" => format!("o{i}"),
                    "v" => i as i64,
                }),
                resolver.as_ref(),
            )
            .expect("fixture insert lowers through the dictionary scope");
        let resp = leader
            .execute_as(owner.clone(), "app", &batch.build())
            .await
            .expect("fixture write");
        assert!(!resp.results.is_empty(), "write failed: {resp:?}");
    }
}

/// Source wrapper dispatching per destination (ONE instance is shared by
/// BOTH target loops — the supervisor clones one `Arc` into every spawn):
/// `app/main` pulls answer honestly ONCE, then serve a REGRESSED leader
/// epoch after an explicit trigger; `app/other` applies its batch and parks
/// inside apply, then returns a stale epoch after release so teardown finishes.
struct StaleMainHonestOtherSource {
    inner: InProcessReplSource,
    main_pulls: AtomicUsize,
    other_pulls: AtomicUsize,
    main_second_pull: Arc<Notify>,
}
#[async_trait]
impl ReplSource for StaleMainHonestOtherSource {
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError> {
        self.inner.hello(node_id).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        if repo == "main" && self.main_pulls.fetch_add(1, Ordering::SeqCst) != 0 {
            // Second contact: a regressed epoch → StaleLeaderEpoch in the
            // loop (leader epochs start at 1).
            self.main_second_pull.notified().await;
            let mut regressed = self
                .inner
                .pull(db, repo, from_version, limit, Some(0))
                .await?;
            if let ReplResponse::Pull { leader_epoch, .. } = &mut regressed {
                *leader_epoch = 0;
            }
            return Ok(regressed);
        }
        if repo == "other" && self.other_pulls.fetch_add(1, Ordering::SeqCst) != 0 {
            let mut stale = self
                .inner
                .pull(db, repo, from_version, limit, Some(0))
                .await?;
            if let ReplResponse::Pull { leader_epoch, .. } = &mut stale {
                *leader_epoch = 0;
            }
            return Ok(stale);
        }
        self.inner
            .pull(db, repo, from_version, limit, wait_ms)
            .await
    }
}

/// Scoping the silent `main` exit proves the still-live sibling preserves the lease.
struct ReleasePark(Arc<Notify>);
impl Drop for ReleasePark {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[tokio::test]
async fn multi_target_exit_refcount_last_exit_removes() {
    let leader = build_db().await;
    // Leader rows BEFORE the start in BOTH repos: each loop's first contact
    // carries events and applies immediately (no long-poll — determinism).
    write_rows(&leader, 0, 3).await;
    write_other_rows(&leader, 0, 2).await;

    let follower = build_db().await;
    create_two_target_subscription(&follower).await;

    let main_second_pull = Arc::new(Notify::new());

    let factory: ReplSourceFactory = {
        let leader = leader.clone();
        let main_second_pull = Arc::clone(&main_second_pull);
        Arc::new(move |_sub: &Subscription| {
            Arc::new(StaleMainHonestOtherSource {
                inner: InProcessReplSource::new((*leader).clone()),
                main_pulls: AtomicUsize::new(0),
                other_pulls: AtomicUsize::new(0),
                main_second_pull: Arc::clone(&main_second_pull),
            }) as Arc<dyn ReplSource>
        })
    };
    // Run-forever supervisor; short long-poll budget so the final teardown
    // joins promptly.
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let exited = Arc::new(Notify::new());
    let _cleanup = ReleasePark(Arc::clone(&release));
    let sup = SubscriptionSupervisor::new(follower.clone(), factory, "follower-1")
        .with_poll_wait_ms(100)
        .with_apply_park(Arc::new(ApplyParkHook {
            repo: Some("other".into()),
            after_apply: false,
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
            exited: Arc::clone(&exited),
        }));
    let teardown = sup.teardown_signal();
    let teardown_done = teardown.notified();
    tokio::pin!(teardown_done);
    sup.reconcile().await; // spawns TWO loops under ONE shared lease
    assert_eq!(sup.active_count(), 1, "one handle, two target loops");

    // `main` applies its honest batch, then its second pull is explicitly
    // triggered to return a regressed leader epoch and exit.
    arrived.notified().await;
    main_second_pull.notify_one();
    exited.notified().await;
    assert_eq!(sup.teardown_count(), 0);
    assert!(matches!(
        poll!(&mut teardown_done),
        std::task::Poll::Pending
    ));
    assert_eq!(
        follower
            .subscription_lease("sub_a")
            .map(|l| l.valid.load(Ordering::Acquire)),
        Some(true),
        "lease must remain valid while the other apply guard is held"
    );
    let lease = follower.subscription_lease("sub_a").unwrap();
    {
        let mut writer = Box::pin(lease.apply_gate.write());
        assert!(matches!(poll!(writer.as_mut()), std::task::Poll::Pending));
    }

    // MID-TEST refcount property: `main` has exited, but the parked sibling
    // holds the refcount — the lease is STILL valid and the handle STILL
    // registered (the LAST exit has not happened).
    assert_eq!(
        follower
            .subscription_lease("sub_a")
            .map(|l| l.valid.load(Ordering::Acquire)),
        Some(true),
        "the live `other` loop must keep the shared lease valid"
    );
    assert!(
        sup.is_running("sub_a"),
        "the handle must stay registered while a target lives"
    );

    release.notify_one();
    teardown_done.await;
    assert_eq!(sup.teardown_count(), 1);
    assert!(!sup.is_running("sub_a"));
    assert_eq!(
        follower
            .subscription_lease("sub_a")
            .map(|l| l.valid.load(Ordering::Acquire)),
        None
    );
}

/// A source whose Hello or Pull never answers: the cancellation checkpoints of
/// the loop must not wait for a silent upstream (the production request
/// timeout is 35 s). `entered` is signalled once the silent call is awaited.
struct SilentSource {
    inner: InProcessReplSource,
    silent_hello: bool,
    entered: Arc<Notify>,
}
#[async_trait]
impl ReplSource for SilentSource {
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError> {
        if self.silent_hello {
            self.entered.notify_one();
            return std::future::pending().await;
        }
        self.inner.hello(node_id).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        if !self.silent_hello {
            self.entered.notify_one();
            return std::future::pending().await;
        }
        self.inner
            .pull(db, repo, from_version, limit, wait_ms)
            .await
    }
}

fn honest_factory(leader: &Arc<ShamirDb>) -> ReplSourceFactory {
    let leader = leader.clone();
    Arc::new(move |_sub: &Subscription| {
        Arc::new(InProcessReplSource::new((*leader).clone())) as Arc<dyn ReplSource>
    })
}

/// The row is still ACTIVE in the catalogue (so a pass that ignored the stop
/// would start it again).
async fn assert_row_active(sup: &SubscriptionSupervisor) {
    let rows = sup.read_subscriptions().await.expect("catalogue read");
    assert!(
        rows.iter()
            .any(|row| row.name == "sub_a" && row.is_active()),
        "sub_a must still be an active row: {rows:?}"
    );
}

/// `begin_stop` cancels every running follower WITHOUT the lifecycle lock and
/// without awaiting anything, and a later pass starts nothing although the
/// subscription row is still active.
///
/// Mutants: a `begin_stop` that cancels nothing leaves the loops running (the
/// bounded teardown wait fails); a reconcile that ignores the stop token
/// restarts the row.
#[tokio::test]
async fn begin_stop_cancels_followers_without_the_lock_and_fences_later_starts() {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    write_other_rows(&leader, 0, 2).await;
    let follower = build_db().await;
    create_two_target_subscription(&follower).await;
    let sup = SubscriptionSupervisor::new(follower.clone(), honest_factory(&leader), "follower-1")
        .with_poll_wait_ms(100);
    let teardown = sup.teardown_signal();
    sup.reconcile().await;
    assert!(sup.is_running("sub_a"), "the follower must be running");

    // No `stop_all`, no lifecycle lock: only the stop token signals the loops.
    sup.begin_stop();
    tokio::time::timeout(Duration::from_secs(60), teardown.notified())
        .await
        .expect("every follower loop must exit after begin_stop alone");
    assert_eq!(sup.teardown_count(), 1);
    assert!(!sup.is_running("sub_a"));

    assert_row_active(&sup).await;
    sup.reconcile().await;
    assert!(
        !sup.is_running("sub_a"),
        "a stopping supervisor must start no follower"
    );
    assert_eq!(sup.active_count(), 0);
}

/// The supervisor's start seams take this hook shape (its alias is private to
/// the supervisor module).
type ParkHook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

/// Parks a spawned `reconcile` at a supervisor seam: `entered` is notified when
/// the hook is reached and the hook then waits for `release`.
struct ParkedStart {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl ParkedStart {
    fn new() -> Self {
        Self {
            entered: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        }
    }

    fn hook(&self) -> ParkHook {
        let entered = Arc::clone(&self.entered);
        let release = Arc::clone(&self.release);
        Arc::new(move || {
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
            })
        })
    }

    /// Waits until the start is parked; a reconcile that returns first fails
    /// at once instead of after a budget.
    async fn parked(&self, reconcile: &mut tokio::task::JoinHandle<()>) {
        tokio::select! {
            parked = tokio::time::timeout(Duration::from_secs(60), self.entered.notified()) => {
                parked.expect("the start must park at the seam");
            }
            done = &mut *reconcile => panic!("reconcile returned before the start parked: {done:?}"),
        }
    }
}

fn spawn_reconcile(sup: &Arc<SubscriptionSupervisor>) -> tokio::task::JoinHandle<()> {
    let sup = Arc::clone(sup);
    tokio::spawn(async move { sup.reconcile().await })
}

/// A follower that registers AFTER `begin_stop` was called is born cancelled:
/// an admitted reconcile is parked before its spawn (by the start race hook,
/// which runs under the lifecycle lock), `begin_stop` runs meanwhile, and the
/// released start must still end up with no running follower and no lease,
/// without `stop_all`.
///
/// Mutant: a start that builds its token without the stop token as parent
/// leaves the late follower running (the bounded teardown wait fails).
#[tokio::test]
async fn a_follower_started_after_begin_stop_is_born_cancelled() {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    write_other_rows(&leader, 0, 2).await;
    let follower = build_db().await;
    create_two_target_subscription(&follower).await;
    let parked = ParkedStart::new();
    let sup = Arc::new(
        SubscriptionSupervisor::new(follower.clone(), honest_factory(&leader), "follower-1")
            .with_poll_wait_ms(100)
            .with_start_race_hook(parked.hook()),
    );
    let teardown = sup.teardown_signal();

    let mut reconcile = spawn_reconcile(&sup);
    parked.parked(&mut reconcile).await;
    assert!(!sup.is_running("sub_a"), "nothing is registered yet");

    sup.begin_stop();
    parked.release.notify_one();
    reconcile.await.expect("reconcile task");

    tokio::time::timeout(Duration::from_secs(60), teardown.notified())
        .await
        .expect("the late follower must exit without stop_all");
    assert_eq!(sup.teardown_count(), 1);
    assert!(!sup.is_running("sub_a"));
    assert_eq!(sup.active_count(), 0);
    assert!(
        follower.subscription_lease("sub_a").is_none(),
        "the late follower's lease must be gone"
    );
}

/// Every follower of a start can exit BEFORE the handle is registered (a stop
/// signalled between the spawn and the registration): the last exit then finds
/// nothing to deregister, and the dead handle must not stay registered.
///
/// The registration hook parks the start between the spawn and the insert, so
/// the followers run and exit while it waits.
///
/// Mutant: no sweep after the insert leaves `sub_a` registered with a dead
/// handle and an invalidated lease.
#[tokio::test]
async fn a_follower_that_exits_before_registration_leaves_no_handle() {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    write_other_rows(&leader, 0, 2).await;
    let follower = build_db().await;
    create_two_target_subscription(&follower).await;
    let parked = ParkedStart::new();
    let sup = Arc::new(
        SubscriptionSupervisor::new(follower.clone(), honest_factory(&leader), "follower-1")
            .with_poll_wait_ms(100)
            .with_registration_hook(parked.hook()),
    );
    let teardown = sup.teardown_signal();

    let mut reconcile = spawn_reconcile(&sup);
    parked.parked(&mut reconcile).await;
    assert!(!sup.is_running("sub_a"), "the handle is not registered yet");

    sup.begin_stop();
    tokio::time::timeout(Duration::from_secs(60), teardown.notified())
        .await
        .expect("both followers must exit before the handle is registered");
    assert_eq!(sup.teardown_count(), 1);

    parked.release.notify_one();
    reconcile.await.expect("reconcile task");
    assert!(
        !sup.is_running("sub_a"),
        "a handle whose followers all exited must not stay registered"
    );
    assert_eq!(sup.active_count(), 0);
    assert!(follower.subscription_lease("sub_a").is_none());
}

/// An invalid lease is not an exit: DROP, PAUSE and terminal marking clear it
/// while the followers still run, so a start that registers its handle after
/// that must keep the handle (reconcile and shutdown still have to cancel and
/// join the live followers). Negative control of the post-insert sweep.
///
/// The followers wait on a silent Hello, so they are alive when the lease is
/// invalidated inside the registration hook, before the insert.
///
/// Mutant: a sweep on the invalid lease alone removes the handle and detaches
/// the live followers (`is_running` turns false).
#[tokio::test]
async fn an_invalid_lease_with_live_followers_keeps_the_handle_registered() {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    write_other_rows(&leader, 0, 2).await;
    let follower = build_db().await;
    create_two_target_subscription(&follower).await;
    let entered = Arc::new(Notify::new());
    let factory: ReplSourceFactory = {
        let leader = leader.clone();
        let entered = Arc::clone(&entered);
        Arc::new(move |_sub: &Subscription| {
            Arc::new(SilentSource {
                inner: InProcessReplSource::new((*leader).clone()),
                silent_hello: true,
                entered: Arc::clone(&entered),
            }) as Arc<dyn ReplSource>
        })
    };
    let parked = ParkedStart::new();
    let sup = Arc::new(
        SubscriptionSupervisor::new(follower.clone(), factory, "follower-1")
            .with_registration_hook(parked.hook()),
    );

    let mut reconcile = spawn_reconcile(&sup);
    parked.parked(&mut reconcile).await;
    tokio::time::timeout(Duration::from_secs(60), entered.notified())
        .await
        .expect("a follower must be waiting on its Hello");
    follower
        .subscription_lease("sub_a")
        .expect("the lease is issued")
        .valid
        .store(false, Ordering::Release);

    parked.release.notify_one();
    reconcile.await.expect("reconcile task");
    assert!(
        sup.is_running("sub_a"),
        "an invalid lease with live followers must not be swept"
    );

    sup.begin_stop();
    sup.stop_all().await;
    assert!(!sup.is_running("sub_a"));
}

/// The done flags are set BEFORE the last wrapper waits for the replication
/// control lock, so they do not prove the teardown finished: a handle whose
/// loops all returned and whose lease is invalid (a PAUSE) but whose last
/// wrapper still waits for the control lock must stay registered, so that
/// `stop_all` still joins that wrapper (it owns the database until it is done).
///
/// The test holds the control lock, stops the followers (at least one waits on
/// a silent Hello, both exit on the stop), invalidates the lease, waits for the signal the
/// last wrapper gives right before it waits for the held lock (every loop
/// returned, every done flag is set), releases the parked start so it registers,
/// and only then lets the wrapper finish. No pause is involved.
///
/// Mutant: a sweep on the invalid lease plus the done flags removes the handle
/// and `stop_all` would find nothing to join (`is_running` turns false early).
#[tokio::test]
async fn a_handle_whose_last_wrapper_is_still_tearing_down_stays_registered() {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    write_other_rows(&leader, 0, 2).await;
    let follower = build_db().await;
    create_two_target_subscription(&follower).await;
    let entered = Arc::new(Notify::new());
    let factory: ReplSourceFactory = {
        let leader = leader.clone();
        let entered = Arc::clone(&entered);
        Arc::new(move |_sub: &Subscription| {
            Arc::new(SilentSource {
                inner: InProcessReplSource::new((*leader).clone()),
                silent_hello: true,
                entered: Arc::clone(&entered),
            }) as Arc<dyn ReplSource>
        })
    };
    let parked = ParkedStart::new();
    let sup = Arc::new(
        SubscriptionSupervisor::new(follower.clone(), factory, "follower-1")
            .with_registration_hook(parked.hook()),
    );
    let teardown = sup.teardown_signal();
    let teardown_entered = sup.teardown_entered_signal();

    let mut reconcile = spawn_reconcile(&sup);
    parked.parked(&mut reconcile).await;
    tokio::time::timeout(Duration::from_secs(60), entered.notified())
        .await
        .expect("a follower must be waiting on its Hello");

    // Hold the control lock: the last wrapper will wait for it after its loop returned.
    let holder_db = follower.clone();
    let hold = Arc::new(Notify::new());
    let holding = Arc::new(Notify::new());
    let holder = {
        let (hold, holding) = (Arc::clone(&hold), Arc::clone(&holding));
        tokio::spawn(async move {
            let control = holder_db.lock_replication_control().await;
            holding.notify_one();
            hold.notified().await;
            drop(control);
        })
    };
    tokio::time::timeout(Duration::from_secs(60), holding.notified())
        .await
        .expect("the control lock must be taken");

    sup.begin_stop();
    follower
        .subscription_lease("sub_a")
        .expect("the lease is issued")
        .valid
        .store(false, Ordering::Release);
    tokio::time::timeout(Duration::from_secs(60), teardown_entered.notified())
        .await
        .expect("the last wrapper must reach the wait for the control lock");

    parked.release.notify_one();
    reconcile.await.expect("reconcile task");
    assert!(
        sup.is_running("sub_a"),
        "a handle whose last wrapper has not finished its teardown must stay registered"
    );

    hold.notify_one();
    holder.await.expect("holder task");
    tokio::time::timeout(Duration::from_secs(60), teardown.notified())
        .await
        .expect("the last wrapper must finish once the control lock is free");
    assert!(
        !sup.is_running("sub_a"),
        "the last wrapper deregisters its own handle"
    );
}

/// A source that announces every non-empty pull reply before the follower
/// moves on to apply it.
struct PullNotifySource {
    inner: InProcessReplSource,
    pulled: Arc<Notify>,
}
#[async_trait]
impl ReplSource for PullNotifySource {
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError> {
        self.inner.hello(node_id).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        let reply = self
            .inner
            .pull(db, repo, from_version, limit, wait_ms)
            .await;
        // Announced only for a NON-EMPTY batch (an empty one encodes as the one-byte
        // msgpack array 0x90, an error carries no batch): only then does the
        // follower go on to the identity fence and the apply gate.
        if matches!(&reply, Ok(ReplResponse::Pull { events, .. }) if events.len() > 1) {
            self.pulled.notify_one();
        }
        reply
    }
}

/// A stop that arrives while a received batch waits for the apply gate admits
/// no apply: the test holds the subscription's apply gate (taken in the start
/// race hook, before any follower exists), lets the followers pull and park
/// on the gate, stops, and releases the gate; nothing may be applied.
///
/// The pause after the first pull reply only gives the followers time to
/// reach the gate: a slow runner can weaken the check, never fail it.
///
/// Mutant: no cancellation check after the gate applies the batch once the
/// gate opens (the bookmarks advance).
#[tokio::test]
async fn a_stop_seen_while_parked_on_the_apply_gate_applies_nothing() {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    write_other_rows(&leader, 0, 2).await;
    let follower = build_db().await;
    create_two_target_subscription(&follower).await;
    let pulled = Arc::new(Notify::new());
    let factory: ReplSourceFactory = {
        let leader = leader.clone();
        let pulled = Arc::clone(&pulled);
        Arc::new(move |_sub: &Subscription| {
            Arc::new(PullNotifySource {
                inner: InProcessReplSource::new((*leader).clone()),
                pulled: Arc::clone(&pulled),
            }) as Arc<dyn ReplSource>
        })
    };
    let release_gate = Arc::new(Notify::new());
    let hook_db = follower.clone();
    let release_h = Arc::clone(&release_gate);
    let sup = SubscriptionSupervisor::new(follower.clone(), factory, "follower-1")
        .with_poll_wait_ms(100)
        .with_start_race_hook(Arc::new(move || {
            let lease = hook_db
                .subscription_lease("sub_a")
                .expect("the lease is issued before the hook");
            let release = Arc::clone(&release_h);
            Box::pin(async move {
                let taken = Arc::new(Notify::new());
                let taken_in_task = Arc::clone(&taken);
                tokio::spawn(async move {
                    let gate = lease.apply_gate.write().await;
                    taken_in_task.notify_one();
                    release.notified().await;
                    drop(gate);
                });
                taken.notified().await;
            })
        }));
    let teardown = sup.teardown_signal();

    sup.reconcile().await;
    tokio::time::timeout(Duration::from_secs(60), pulled.notified())
        .await
        .expect("a follower must receive a pull reply");
    tokio::time::sleep(Duration::from_millis(300)).await;

    sup.begin_stop();
    release_gate.notify_one();
    tokio::time::timeout(Duration::from_secs(60), teardown.notified())
        .await
        .expect("both followers must exit");

    for repo in ["main", "other"] {
        let bookmark = follower
            .get_db("app")
            .and_then(|db| db.get_repo(repo))
            .expect("follower repo")
            .replication_bookmark()
            .await
            .expect("bookmark");
        assert_eq!(
            bookmark, 0,
            "app/{repo}: a stopped follower applied a batch"
        );
    }
}

/// A follower that waits for a silent upstream (Hello or Pull never answers)
/// exits on `begin_stop` at once instead of after the request timeout.
///
/// Mutant: a Hello or Pull awaited without a cancellation select leaves the
/// loop waiting (the bounded teardown wait fails).
#[tokio::test]
async fn begin_stop_does_not_wait_for_a_silent_upstream() {
    for silent_hello in [true, false] {
        let leader = build_db().await;
        write_rows(&leader, 0, 3).await;
        write_other_rows(&leader, 0, 2).await;
        let follower = build_db().await;
        create_two_target_subscription(&follower).await;
        let entered = Arc::new(Notify::new());
        let factory: ReplSourceFactory = {
            let leader = leader.clone();
            let entered = Arc::clone(&entered);
            Arc::new(move |_sub: &Subscription| {
                Arc::new(SilentSource {
                    inner: InProcessReplSource::new((*leader).clone()),
                    silent_hello,
                    entered: Arc::clone(&entered),
                }) as Arc<dyn ReplSource>
            })
        };
        let sup = SubscriptionSupervisor::new(follower.clone(), factory, "follower-1");
        let teardown = sup.teardown_signal();
        sup.reconcile().await;
        tokio::time::timeout(Duration::from_secs(60), entered.notified())
            .await
            .expect("a loop must reach the silent call");

        sup.begin_stop();

        tokio::time::timeout(Duration::from_secs(60), teardown.notified())
            .await
            .unwrap_or_else(|_| {
                panic!("silent_hello={silent_hello}: the loops must exit on begin_stop")
            });
        assert!(!sup.is_running("sub_a"));
    }
}

/// `app/other` answers its first pull with a regressed epoch: its loop ends on
/// an error that marks nothing, `app/main` runs on. Later pulls of `app/other`
/// are served, or never answered when `then_silent`.
struct OtherFailsOnce {
    inner: InProcessReplSource,
    failed: Arc<AtomicUsize>,
    main_pulls: Arc<AtomicUsize>,
    then_silent: bool,
}

#[async_trait]
impl ReplSource for OtherFailsOnce {
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError> {
        self.inner.hello(node_id).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        if repo == "main" {
            self.main_pulls.fetch_add(1, Ordering::SeqCst);
        } else if self.failed.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(ReplError::StaleLeaderEpoch {
                observed: 0,
                max_seen: 1,
            });
        } else if self.then_silent {
            return std::future::pending().await;
        }
        self.inner
            .pull(db, repo, from_version, limit, wait_ms)
            .await
    }
}

/// A two-target follower over [`OtherFailsOnce`], and its count of `app/main`
/// pulls.
async fn stopping_other(then_silent: bool) -> (SubscriptionSupervisor, Arc<AtomicUsize>) {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    write_other_rows(&leader, 0, 2).await;
    let follower = build_db().await;
    create_two_target_subscription(&follower).await;
    let failed = Arc::new(AtomicUsize::new(0));
    let main_pulls = Arc::new(AtomicUsize::new(0));
    let factory: ReplSourceFactory = {
        let main_pulls = Arc::clone(&main_pulls);
        Arc::new(move |_sub: &Subscription| {
            Arc::new(OtherFailsOnce {
                inner: InProcessReplSource::new((*leader).clone()),
                failed: Arc::clone(&failed),
                main_pulls: Arc::clone(&main_pulls),
                then_silent,
            }) as Arc<dyn ReplSource>
        })
    };
    let sup = SubscriptionSupervisor::new(follower, factory, "follower-1").with_poll_wait_ms(50);
    (sup, main_pulls)
}

/// Waits for a `status_message` containing `part`.
async fn wait_for_note(sup: &SubscriptionSupervisor, part: &str) {
    let mut last = None;
    for _ in 0..500 {
        let row = sup
            .read_subscription_row("sub_a")
            .await
            .expect("catalogue read")
            .expect("row");
        last = row
            .get("status_message")
            .and_then(|value| value.as_str())
            .map(String::from);
        if last.as_deref().is_some_and(|text| text.contains(part)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("status never said {part:?}: {last:?}");
}

#[tokio::test]
async fn one_stopped_target_is_started_again_and_its_note_cleared() {
    let (sup, _) = stopping_other(false).await;
    sup.reconcile().await;
    wait_for_note(&sup, "app/other stopped").await;
    // One reconcile tick of the server; the loop flags its failure after the note.
    for _ in 0..500 {
        sup.reconcile().await;
        let row = sup.read_subscription_row("sub_a").await.unwrap().unwrap();
        let note = row.get("status_message").and_then(|value| value.as_str());
        if !note.is_some_and(|text| text.contains("stopped")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    wait_for_note(&sup, "replication progress restored").await;
    let other = sup.local.get_db("app").and_then(|db| db.get_repo("other"));
    let other = other.expect("follower repo");
    let mut applied = 0;
    for _ in 0..500 {
        applied = other.replication_bookmark().await.expect("bookmark");
        if applied > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(applied > 0, "app/other was never started again");
    sup.stop_all().await;
}

#[tokio::test]
async fn a_healthy_target_keeps_the_note_of_a_stopped_one() {
    let (sup, main_pulls) = stopping_other(true).await;
    sup.reconcile().await;
    wait_for_note(&sup, "app/other stopped").await;
    // Restart both targets: `app/other` then stays silent, `app/main` pulls.
    let before_restart = main_pulls.load(Ordering::SeqCst);
    let lease = sup.local.subscription_lease("sub_a");
    for _ in 0..500 {
        sup.reconcile().await;
        let live = sup.local.subscription_lease("sub_a");
        if let (Some(old), Some(new)) = (&lease, &live) {
            if !Arc::ptr_eq(old, new) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // A second pull of the new loop shows that its first one was processed.
    let target = main_pulls.load(Ordering::SeqCst).max(before_restart) + 2;
    for _ in 0..500 {
        if main_pulls.load(Ordering::SeqCst) >= target {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(main_pulls.load(Ordering::SeqCst) >= target);
    wait_for_note(&sup, "app/other stopped").await;
    sup.stop_all().await;
}

/// Round B2 — status writers of INDEPENDENT `ShamirDb` instances must not
/// serialize on a process-wide lock: A parks on ITS OWN replication control
/// lock while B's `clear_stopped_note` completes. The pre-fix path held the
/// process-wide `STATUS_NOTES` mutex across the write, so the B timeout
/// below fails there.
#[tokio::test]
async fn independent_instances_do_not_serialize_on_status_writes() {
    let (a, b) = (build_db().await, build_db().await);
    create_two_target_subscription(&a).await;
    create_two_target_subscription(&b).await;
    let generation_a = sub_generation(&a, "sub_a").await;
    let generation_b = sub_generation(&b, "sub_a").await;
    a.set_subscription_status_message(
        "sub_a",
        "follower of app/main stopped: reason",
        generation_a,
    )
    .await
    .unwrap();
    // Park A on its OWN instance control lock, held by this task.
    let guard = a.lock_replication_control().await;
    let token = CancellationToken::new();
    let writer = clear_stopped_note(
        (&a, None, &token),
        Some("sub_a"),
        ("app", "main"),
        1,
        generation_a,
        None,
    );
    tokio::pin!(writer);
    assert!(poll!(&mut writer).is_pending());
    // B, an INDEPENDENT instance, completes without waiting for A.
    let cleared = tokio::time::timeout(
        Duration::from_secs(5),
        clear_stopped_note(
            (&b, None, &token),
            Some("sub_a"),
            ("app", "main"),
            1,
            generation_b,
            None,
        ),
    )
    .await
    .expect("instance B's status write must not wait on instance A");
    assert!(cleared, "instance B's write succeeds");
    drop(guard);
    assert!(writer.await, "instance A's check succeeds after release");
}
