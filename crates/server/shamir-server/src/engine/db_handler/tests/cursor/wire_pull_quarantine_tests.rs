use std::sync::Arc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{alter_repo, DurabilityOverride};
use shamir_query_types::durability::ReplicationServe;
use shamir_query_types::wire::repl::{ReplRequest, ReplResponse, REPL_CAP_IDENTITY_FENCE};
use shamir_query_types::wire::WireFaultCode;
use tokio::sync::Notify;

use crate::db_handler::handler::ShamirDbHandler;
use crate::db_handler::handlers::repl_handler::{PullRetryHook, PULL_RETRY_HOOK};

#[tokio::test]
async fn pending_wire_long_poll_refuses_after_quarantine_flip() {
    let handler = build_handler().await;
    let db = handler.db();
    let hook = Arc::new(PullRetryHook {
        entered: Notify::new(),
        release: Notify::new(),
    });
    let task_hook = hook.clone();
    let task_handler = handler.clone();
    let pending = tokio::spawn(async move {
        PULL_RETRY_HOOK
            .scope(task_hook, async move {
                task_handler
                    .handle_repl(
                        &alice_replicator_session(),
                        ReplRequest::Pull {
                            db: "app".into(),
                            repo: "main".into(),
                            from_version: u64::MAX,
                            limit: 10,
                            wait_ms: Some(30_000),
                            capabilities: None,
                        },
                    )
                    .await
            })
            .await
    });
    hook.entered.notified().await;

    let mut batch = Batch::new();
    batch.id(1);
    batch.op(
        "crp",
        shamir_query_builder::ddl::replication_profile("prof_retry").stream(
            shamir_query_builder::ddl::repl_scope("app")
                .repo("main")
                .build(),
            shamir_query_types::admin::ReplDirection::Pull,
            shamir_query_types::admin::ReplMode::ReadOnly,
        ),
    );
    batch.op(
        "cs",
        shamir_query_builder::ddl::subscription(
            "sub_retry",
            "tcp://leader:9000",
            "pub",
            "prof_retry",
        ),
    );
    db.execute("app", &batch.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    db.mark_subscription_resync_required("sub_retry", 100, 42)
        .await
        .unwrap();
    hook.release.notify_one();
    assert!(matches!(
        pending.await.unwrap(),
        ReplResponse::Error {
            fault_code: WireFaultCode::ResyncRequired,
            ..
        }
    ));
}

/// #2627 regression: a legacy follower (no `identity_fence` capability)
/// pulling a `completed_reseed` repo is refused with the typed
/// `unsupported_operation` code — the code the follower loop maps to its
/// terminal identity refusal — while a fence-capable follower is served.
/// Before this fix the leader sent the generic `validation` code, so the
/// refusal was indistinguishable from a transient fault.
#[tokio::test]
async fn legacy_pull_refusal_carries_unsupported_operation() {
    let handler = build_handler().await;
    let db = handler.db();
    let mut b = Batch::new();
    b.id(1);
    b.op(
        "ar",
        alter_repo("main").durability(Some(DurabilityOverride {
            replication_serve: Some(ReplicationServe::CompletedReseed),
            ..Default::default()
        })),
    );
    db.execute("app", &b.try_build().expect("batch encoding"))
        .await
        .expect("alter repo");
    let pull = |capabilities: Option<Vec<String>>| {
        let handler = Arc::clone(&handler);
        async move {
            handler
                .handle_repl(
                    &alice_replicator_session(),
                    ReplRequest::Pull {
                        db: "app".into(),
                        repo: "main".into(),
                        from_version: 0,
                        limit: 10,
                        wait_ms: None,
                        capabilities,
                    },
                )
                .await
        }
    };
    let refused = pull(None).await;
    assert!(matches!(
        refused,
        ReplResponse::Error {
            fault_code: WireFaultCode::UnsupportedOperation,
            ..
        }
    ));
    let served = pull(Some(vec![REPL_CAP_IDENTITY_FENCE.to_string()])).await;
    assert!(
        matches!(served, ReplResponse::Pull { .. }),
        "a fence-capable follower is served, got: {served:?}"
    );
}

fn alice_replicator_session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(false, true, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        UnixNanos::now().as_u64(),
    )
}

async fn build_handler() -> Arc<ShamirDbHandler> {
    let db = ShamirDb::init_memory().await.expect("init database");
    let alice = Actor::User(principal64([0xAB; 16]));
    db.create_db_as("app", alice.clone())
        .await
        .expect("create_db");
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
        alice,
    )
    .await
    .expect("create owned repo");
    Arc::new(ShamirDbHandler::new(Arc::new(db)))
}
