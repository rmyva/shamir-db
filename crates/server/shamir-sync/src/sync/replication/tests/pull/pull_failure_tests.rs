//! A Pull that cannot be served is not a journal gap: the follower goes on,
//! and only a gap the leader confirms stops it.

use std::sync::Arc;

use async_trait::async_trait;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::BatchLimits;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::repl::{ReplRepoInfo, ReplResponse};
use shamir_query_types::wire::replicated::ReplicatedEvent as WireReplicatedEvent;
use shamir_query_types::wire::WireFaultCode;
use tokio_util::sync::CancellationToken;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::test_support::field_scope;
use crate::replication::follower_loop::{run_follower_loop, FollowerLoopConfig};
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;

async fn database() -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("init memory db");
    db.create_db("app").await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo("app", config).await.expect("add repo");
    db
}

async fn run(source: Arc<dyn ReplSource>) -> (ShamirDb, Result<(), ReplError>) {
    let follower = database().await;
    let config = FollowerLoopConfig::new("follower", "app", "main")
        .with_poll_wait_ms(20)
        .with_max_iterations(3);
    let result = run_follower_loop(
        Arc::new(follower.clone()),
        source,
        config,
        CancellationToken::new(),
    )
    .await;
    (follower, result)
}

async fn bookmark(db: &ShamirDb) -> u64 {
    db.get_db("app")
        .and_then(|db| db.get_repo("main"))
        .expect("repo")
        .replication_bookmark()
        .await
        .expect("bookmark")
}

// Red before: the leader answered `gap_at` and the loop ended in `JournalGap`.
#[tokio::test]
async fn an_event_larger_than_a_reply_is_an_error_not_a_gap() {
    let leader = database().await;
    let (resolver, scope) = field_scope(&leader, "app", "main", &["id", "payload"]).await;
    let payload = "x".repeat(9 * 1024 * 1024);
    let mut batch = Batch::named("large");
    batch.transactional();
    batch.scopes([scope]);
    batch.limits(BatchLimits {
        max_result_size: BatchLimits::CEILING.max_result_size,
        ..BatchLimits::default()
    });
    for (alias, id) in [("first", "a"), ("second", "b")] {
        batch
            .try_insert(
                alias,
                insert("items").row(doc! { "id" => id, "payload" => payload.clone() }),
                resolver.as_ref(),
            )
            .expect("insert lowers");
    }
    leader
        .execute("app", &batch.build())
        .await
        .expect("commit 18 MiB");
    let source = InProcessReplSource::new(leader);

    let reply = source
        .pull("app", "main", 1, 100, None)
        .await
        .expect("pull");
    assert!(
        matches!(
            reply,
            ReplResponse::Error {
                fault_code: WireFaultCode::ResultTooLarge,
                ..
            }
        ),
        "expected ResultTooLarge"
    );

    let (follower, result) = run(Arc::new(source)).await;
    result.expect("the loop goes on");
    assert_eq!(bookmark(&follower).await, 0);
}

/// Reports `gap_at = 1` with no range; its Hello gives `floor`, if any.
struct BareGap {
    floor: Option<u64>,
}

#[async_trait]
impl ReplSource for BareGap {
    async fn hello(&self, _node_id: &str) -> Result<ReplResponse, ReplError> {
        let Some(journal_floor) = self.floor else {
            return Err(ReplError::Transport("no hello".into()));
        };
        Ok(ReplResponse::Hello {
            leader_epoch: 1,
            repos: vec![ReplRepoInfo {
                db: "app".into(),
                repo: "main".into(),
                current_version: 20,
                journal_floor,
                repo_lineage_id: Some([1; 16]),
                history_epoch: Some(0),
                gap_first: None,
                gap_through: None,
                schema_digest: None,
                settled_version: None,
                publications: Vec::new(),
                tables: Vec::new(),
            }],
        })
    }

    async fn pull(
        &self,
        _db: &str,
        _repo: &str,
        _from_version: u64,
        _limit: u32,
        _wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        let events: Vec<WireReplicatedEvent> = Vec::new();
        Ok(ReplResponse::Pull {
            schema_digest: None,
            repo_lineage_id: Some([1; 16]),
            history_epoch: Some(0),
            gap_first: None,
            gap_through: None,
            leader_epoch: 1,
            events: wire_encode(&events).expect("encode"),
            gap_at: Some(1),
            current_version: 20,
        })
    }
}

// Red before: a gap without a range or a floor stopped the loop at once. A
// leader of the previous version answers a failed journal read that way.
#[tokio::test]
async fn an_unconfirmed_gap_is_asked_again() {
    let (_, result) = run(Arc::new(BareGap { floor: None })).await;
    result.expect("the loop goes on");
}

#[tokio::test]
async fn a_gap_below_the_journal_floor_still_stops_the_follower() {
    let (_, result) = run(Arc::new(BareGap { floor: Some(10) })).await;
    assert!(
        matches!(result, Err(ReplError::JournalGap { gap_at: 1, .. })),
        "{result:?}"
    );
}
