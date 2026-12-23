//! What is not the end of a follower: a failing Hello, a schema rule a seed
//! cannot carry, a lost session, a leader key that does not match, an idle pause; and which event a rejection
//! names.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::wire::replicated::ReplicatedEvent as WireReplicatedEvent;
use shamir_query_types::wire::WireFaultCode;
use tokio_util::sync::CancellationToken;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::{run_follower_loop, FollowerLoopConfig};
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::{live_schema, ReplSource};
use crate::replication::supervisor::{ReplSourceFactory, Subscription, SubscriptionSupervisor};

use super::{
    bookmark, build_db, create_profile_and_subscription, sub_binding_generation, sub_state,
    write_rows,
};

/// What the first Hellos answer instead of the listing.
#[derive(Clone, Copy, Debug)]
enum BadHello {
    Fault(WireFaultCode),
    Unlisted,
}

struct FailingHello {
    inner: InProcessReplSource,
    bad: BadHello,
    remaining: Arc<AtomicUsize>,
}

#[async_trait]
impl ReplSource for FailingHello {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        let failing = self
            .remaining
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .is_ok();
        if !failing {
            return self.inner.hello(node).await;
        }
        Ok(match self.bad {
            BadHello::Fault(fault_code) => ReplResponse::Error {
                leader_epoch: 1,
                fault_code,
            },
            BadHello::Unlisted => ReplResponse::Hello {
                leader_epoch: 1,
                repos: Vec::new(),
            },
        })
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        self.inner.pull(db, repo, from, limit, wait).await
    }
}

async fn wait_for_version(follower: &ShamirDb, target: u64) {
    for _ in 0..500 {
        if bookmark(follower).await >= target {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!(
        "bookmark never reached {target}; state {:?}",
        sub_state(follower, "sub_a").await
    );
}

/// The follower starts while the Hello fails and converges once it answers.
async fn converges_after(bad: BadHello) {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    let version = leader.current_commit_version("app", "main").await.unwrap();
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let remaining = Arc::new(AtomicUsize::new(2));
    let factory: ReplSourceFactory = {
        let (leader, remaining) = (Arc::clone(&leader), Arc::clone(&remaining));
        Arc::new(move |_: &Subscription| {
            Arc::new(FailingHello {
                inner: InProcessReplSource::new((*leader).clone()),
                bad,
                remaining: Arc::clone(&remaining),
            }) as Arc<dyn ReplSource>
        })
    };
    let sup =
        SubscriptionSupervisor::new(follower.clone(), factory, "follower-1").with_poll_wait_ms(20);
    sup.reconcile().await;
    wait_for_version(&follower, version).await;
    assert_eq!(
        sub_state(&follower, "sub_a").await.as_deref(),
        Some("active"),
        "{bad:?}"
    );
    assert_eq!(remaining.load(Ordering::Acquire), 0);
    sup.stop_all().await;
}

#[tokio::test]
async fn an_error_reply_to_hello_is_retried() {
    for code in [
        WireFaultCode::Internal,
        WireFaultCode::AccessDenied,
        WireFaultCode::Validation,
        WireFaultCode::UnsupportedOperation,
    ] {
        converges_after(BadHello::Fault(code)).await;
    }
}

#[tokio::test]
async fn a_hello_without_the_repository_is_retried() {
    converges_after(BadHello::Unlisted).await;
}

/// Stores one rule with `key` on the leader's `items`, as DDL would.
async fn set_rule(leader: &ShamirDb, key: &str) {
    let repo = leader.get_db("app").unwrap().get_repo("main").unwrap();
    let manager = repo.repo_interner().await.unwrap();
    let field = manager.get().await.unwrap().touch_ind("v").unwrap();
    let mut rule = new_map();
    rule.insert(
        "path".to_string(),
        QueryValue::List(vec![QueryValue::Int(field.into_key().id() as i64)]),
    );
    rule.insert("type".to_string(), QueryValue::Str("int".into()));
    rule.insert(key.to_string(), QueryValue::Bool(true));
    let mut row = leader
        .system_store()
        .load_table_record("app", "main", "items")
        .await
        .unwrap()
        .expect("table row");
    if let QueryValue::Map(fields) = &mut row {
        fields.insert(
            "schema".to_string(),
            QueryValue::List(vec![QueryValue::Map(rule)]),
        );
    }
    leader.system_store().save_table_meta(&row).await.unwrap();
}

#[tokio::test]
async fn a_rule_a_seed_cannot_carry_does_not_stop_a_follower() {
    for key in [
        "default",
        "auto_now",
        "auto_now_add",
        "foreign_key",
        "scalar",
        "transform",
    ] {
        let leader = build_db().await;
        write_rows(&leader, 0, 2).await;
        let version = leader.current_commit_version("app", "main").await.unwrap();
        let plain = live_schema(&leader, "app", "main").await.unwrap();
        set_rule(&leader, key).await;
        let with_rule = live_schema(&leader, "app", "main")
            .await
            .unwrap_or_else(|error| panic!("{key}: {error}"));
        assert_ne!(plain, with_rule, "{key} must show in the digest");

        let follower = build_db().await;
        create_profile_and_subscription(&follower).await;
        let factory: ReplSourceFactory = {
            let leader = Arc::clone(&leader);
            Arc::new(move |_: &Subscription| {
                Arc::new(InProcessReplSource::new((*leader).clone())) as Arc<dyn ReplSource>
            })
        };
        let sup = SubscriptionSupervisor::new(follower.clone(), factory, "follower-1")
            .with_poll_wait_ms(20);
        sup.reconcile().await;
        wait_for_version(&follower, version).await;
        assert_eq!(
            sub_state(&follower, "sub_a").await.as_deref(),
            Some("active"),
            "{key}"
        );
        sup.stop_all().await;
    }
}

/// Loses its session on the first pull and records the order of the calls.
struct DroppedSession {
    inner: InProcessReplSource,
    lost: AtomicU64,
    calls: Mutex<Vec<&'static str>>,
}

#[async_trait]
impl ReplSource for DroppedSession {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        self.calls.lock().unwrap().push("hello");
        self.inner.hello(node).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        self.calls.lock().unwrap().push("pull");
        if self.lost.load(Ordering::Acquire) == 0 {
            self.lost.store(1, Ordering::Release);
            return Err(ReplError::Transport("connection reset".into()));
        }
        self.inner.pull(db, repo, from, limit, wait).await
    }

    fn sessions_lost(&self) -> u64 {
        self.lost.load(Ordering::Acquire)
    }
}

#[tokio::test(start_paused = true)]
async fn a_lost_session_says_hello_before_it_pulls() {
    let leader = build_db().await;
    let follower = build_db().await;
    let source = Arc::new(DroppedSession {
        inner: InProcessReplSource::new((*leader).clone()),
        lost: AtomicU64::new(0),
        calls: Mutex::new(Vec::new()),
    });
    run_follower_loop(
        follower,
        Arc::clone(&source) as Arc<dyn ReplSource>,
        FollowerLoopConfig::new("follower-1", "app", "main")
            .with_poll_wait_ms(0)
            .with_max_iterations(2),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        *source.calls.lock().unwrap(),
        ["hello", "pull", "hello", "pull"]
    );
}

/// Six failed pulls, one that finds the replica caught up, six more failures.
struct IdleBetweenFailures {
    inner: InProcessReplSource,
    pulls: AtomicUsize,
}

#[async_trait]
impl ReplSource for IdleBetweenFailures {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        self.inner.hello(node).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        _wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        if self.pulls.fetch_add(1, Ordering::AcqRel) != 6 {
            return Err(ReplError::Transport("flake".into()));
        }
        let mut reply = self.inner.pull(db, repo, from, limit, Some(0)).await?;
        if let ReplResponse::Pull {
            events,
            current_version,
            ..
        } = &mut reply
        {
            *events = wire_encode(&Vec::<WireReplicatedEvent>::new()).expect("empty list");
            *current_version = from - 1;
        }
        Ok(reply)
    }
}

async fn status_message(db: &ShamirDb) -> Option<String> {
    let table = db.system_store().subscriptions_table().await.unwrap();
    let refs = new_map();
    let ctx = table
        .info_store_read_view()
        .filter_context(&refs)
        .await
        .unwrap();
    let query = shamir_db::query::read::ReadQuery::new("subscriptions");
    let result = table.read(&query, &ctx).await.unwrap();
    let row = result.records[0].as_value().into_owned();
    row.get("status_message")
        .and_then(|value| value.as_str())
        .map(String::from)
}

#[tokio::test(start_paused = true)]
async fn an_idle_healthy_follower_reports_no_stall() {
    let leader = build_db().await;
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let generation = sub_binding_generation(&follower, "sub_a")
        .await
        .expect("row carries binding_generation");
    let lease = {
        let control = follower.lock_replication_control().await;
        follower
            .take_subscription_lease("sub_a", generation, &control)
            .await
            .expect("lease")
    };
    let mut config = FollowerLoopConfig::new("follower-1", "app", "main")
        .with_poll_wait_ms(0)
        .with_subscription("sub_a")
        .with_max_iterations(13);
    config.lease = Some(lease);
    let source = Arc::new(IdleBetweenFailures {
        inner: InProcessReplSource::new((*leader).clone()),
        pulls: AtomicUsize::new(0),
    });
    run_follower_loop(
        Arc::clone(&follower),
        source,
        config,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(status_message(&follower).await, None);
}

/// Serves the leader's page with the second event's payload broken.
struct SecondEventBroken {
    inner: InProcessReplSource,
    versions: Mutex<Vec<u64>>,
}

#[async_trait]
impl ReplSource for SecondEventBroken {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        self.inner.hello(node).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        let mut reply = self.inner.pull(db, repo, from, limit, wait).await?;
        if let ReplResponse::Pull { events, .. } = &mut reply {
            let mut decoded: Vec<WireReplicatedEvent> =
                wire_decode(events).map_err(|error| ReplError::Decode(error.to_string()))?;
            *self.versions.lock().unwrap() =
                decoded.iter().map(|event| event.commit_version).collect();
            if let Some(second) = decoded.get_mut(1) {
                second.changes[0].value = Some(vec![0xC1]);
            }
            *events =
                wire_encode(&decoded).map_err(|error| ReplError::Decode(error.to_string()))?;
        }
        Ok(reply)
    }
}

#[tokio::test]
async fn a_rejection_names_the_rejected_event() {
    let leader = build_db().await;
    write_rows(&leader, 0, 2).await;
    let follower = build_db().await;
    let source = Arc::new(SecondEventBroken {
        inner: InProcessReplSource::new((*leader).clone()),
        versions: Mutex::new(Vec::new()),
    });
    let error = run_follower_loop(
        Arc::clone(&follower),
        Arc::clone(&source) as Arc<dyn ReplSource>,
        FollowerLoopConfig::new("follower-1", "app", "main")
            .with_poll_wait_ms(0)
            .with_max_iterations(1),
        CancellationToken::new(),
    )
    .await
    .expect_err("an undecodable payload stops the loop");
    let versions = source.versions.lock().unwrap().clone();
    assert_eq!(versions.len(), 2);
    assert!(
        matches!(error, ReplError::ApplyRejected { leader_version, .. } if leader_version == versions[1]),
        "{error:?}"
    );
    assert_eq!(bookmark(&follower).await, versions[0]);
}

/// Answers Hello with a foreign key while `impostor` is set.
struct ForeignKey {
    inner: InProcessReplSource,
    impostor: Arc<AtomicBool>,
}

#[async_trait]
impl ReplSource for ForeignKey {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        if self.impostor.load(Ordering::Acquire) {
            return Err(ReplError::UpstreamKeyMismatch {
                upstream: "127.0.0.1:1".parse().expect("address"),
                observed: "feed".into(),
                expected: "beef".into(),
            });
        }
        self.inner.hello(node).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        if self.impostor.load(Ordering::Acquire) {
            return Err(ReplError::NoSession);
        }
        self.inner.pull(db, repo, from, limit, wait).await
    }
}

#[tokio::test]
async fn a_foreign_key_is_shown_at_once_and_does_not_end_the_subscription() {
    let leader = build_db().await;
    write_rows(&leader, 0, 3).await;
    let version = leader.current_commit_version("app", "main").await.unwrap();
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let impostor = Arc::new(AtomicBool::new(true));
    let factory: ReplSourceFactory = {
        let (leader, impostor) = (Arc::clone(&leader), Arc::clone(&impostor));
        Arc::new(move |_: &Subscription| {
            Arc::new(ForeignKey {
                inner: InProcessReplSource::new((*leader).clone()),
                impostor: Arc::clone(&impostor),
            }) as Arc<dyn ReplSource>
        })
    };
    let sup =
        SubscriptionSupervisor::new(follower.clone(), factory, "follower-1").with_poll_wait_ms(20);
    sup.reconcile().await;
    // Ten backed-off attempts would take far longer than this wait.
    let mut note = None;
    for _ in 0..500 {
        note = status_message(&follower).await;
        if note.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let note = note.expect("the mismatch is in the status");
    assert!(
        note.starts_with("leader key mismatch: ")
            && note.contains("presented feed")
            && note.contains("replication.upstream_pins"),
        "{note}"
    );
    assert_eq!(
        sub_state(&follower, "sub_a").await.as_deref(),
        Some("active")
    );
    assert_eq!(bookmark(&follower).await, 0);

    impostor.store(false, Ordering::Release);
    wait_for_version(&follower, version).await;
    let mut note = status_message(&follower).await;
    for _ in 0..500 {
        if !note.as_deref().is_some_and(|n| n.contains("key mismatch")) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        note = status_message(&follower).await;
    }
    assert!(
        !note.as_deref().is_some_and(|n| n.contains("key mismatch")),
        "{note:?}"
    );
    sup.stop_all().await;
}

/// The first Hello fails; pulls are refused until a Hello has opened a session.
struct NoSessionAtStart {
    inner: InProcessReplSource,
    hellos: AtomicUsize,
    calls: Mutex<Vec<&'static str>>,
}

#[async_trait]
impl ReplSource for NoSessionAtStart {
    async fn hello(&self, node: &str) -> Result<ReplResponse, ReplError> {
        self.calls.lock().unwrap().push("hello");
        if self.hellos.fetch_add(1, Ordering::AcqRel) == 0 {
            return Err(ReplError::Transport("leader down".into()));
        }
        self.inner.hello(node).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from: u64,
        limit: u32,
        wait: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        self.calls.lock().unwrap().push("pull");
        if self.hellos.load(Ordering::Acquire) < 2 {
            return Err(ReplError::NoSession);
        }
        self.inner.pull(db, repo, from, limit, wait).await
    }
}

#[tokio::test(start_paused = true)]
async fn a_pull_without_a_session_brings_the_hello_forward() {
    let leader = build_db().await;
    let follower = build_db().await;
    let source = Arc::new(NoSessionAtStart {
        inner: InProcessReplSource::new((*leader).clone()),
        hellos: AtomicUsize::new(0),
        calls: Mutex::new(Vec::new()),
    });
    run_follower_loop(
        follower,
        Arc::clone(&source) as Arc<dyn ReplSource>,
        FollowerLoopConfig::new("follower-1", "app", "main")
            .with_poll_wait_ms(0)
            .with_max_iterations(2),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(
        *source.calls.lock().unwrap(),
        ["hello", "pull", "hello", "pull"]
    );
}
