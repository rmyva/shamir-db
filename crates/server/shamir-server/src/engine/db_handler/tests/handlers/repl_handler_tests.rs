//! Tests for the leader-side replication pull-API handler
//! (REPLICATION §5, R0-b).
//!
//! Covers:
//! 1. `bad_role` — a session without `replicator` is denied.
//! 2. `Hello` with the role advertises repos the caller can read.
//! 3. `Pull` returns encoded changelog events after writes.
//! 4. `denied_repo` — a `replicator` session without a grant on the repo.
//! 5. Long-poll on an empty tail returns promptly (does not hang).
//! 6. `leader_epoch` is carried on every `ReplResponse`.
//!
//! Fixtures mirror `node_mode_tests.rs`: `alice` owns the `app/main` repo;
//! `bob` owns a separate repo used for the deny case.

use std::sync::Arc;
use std::time::Instant;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::access::{principal64, principal64_from_username, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig, RepoInstance};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use std::rc::Rc;

use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::repl::{
    ReplRepoInfo, ReplRequest, ReplResponse, CURRENT_REPL_PROTO_VER, REPL_CAP_FOLLOWER_PREFIX,
};
use shamir_query_types::wire::replicated::ReplicatedEvent as WireReplicatedEvent;
use shamir_server_security::observability::StreamState;

use crate::db_handler::handler::ShamirDbHandler;
use crate::db_handler::handlers::repl_handler::{hello_response_budget, FAIL_PULL_HEAD_READ};

/// Resolver + wire scope fence for one repo of `db`, built the public way
/// (see `cursor/get_record_tests.rs::repo_scope_named`): touch the fields
/// in the repo interner and mint the write-admission dictionary
/// incarnation.
async fn repo_scope_named(
    shamir: &ShamirDb,
    db: &str,
    repo: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let db_handle = shamir.get_db(db).expect("db exists");
    let instance = db_handle
        .get_repo(repo)
        .unwrap_or_else(|| panic!("repo {repo} exists"));
    let permit = instance
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = instance.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("interner issued a zero id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    (
        Rc::new(dict),
        ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

// ---------------------------------------------------------------------------
// Session fixtures
// ---------------------------------------------------------------------------

/// A plain session for `alice` with only `read_write` — NO `replicator` role.
fn alice_plain_session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    )
}

/// `alice` with the `is_replicator` capability flag set (task #621 — no
/// longer a role string; still owns the `app/main` repo).
fn alice_replicator_session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(false, true, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    )
}

/// `carol` with the `is_replicator` capability flag set but NO ownership of
/// any repo — used for the `denied_repo` case.
fn carol_replicator_session() -> Session {
    Session::new(
        [0xCD; 16],
        "carol".into(),
        SessionPermissions::new(false, true, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    )
}

// ---------------------------------------------------------------------------
// DB / handler fixture
// ---------------------------------------------------------------------------

/// Build a handler over an in-memory `ShamirDb`:
///   - `app` db (owned by `alice`)
///   - `app/main` repo with an `items` table (owned by `alice`)
///   - `app/secret` repo with a `docs` table (owned by `bob`)
///
/// `alice` can read `main` but not `secret`; `carol` can read neither.
async fn build_handler() -> ShamirDbHandler {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    let alice = Actor::User(principal64([0xAB; 16]));
    let bob = Actor::User(principal64_from_username("bob"));

    shamir
        .create_db_as("app", alice.clone())
        .await
        .expect("create_db");

    // alice-owned repo.
    let cfg_main =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir
        .add_repo_as("app", cfg_main, alice)
        .await
        .expect("add main repo");

    // bob-owned repo (alice / carol have no access).
    let cfg_secret =
        RepoConfig::new("secret", BoxRepoFactory::in_memory()).add_table(TableConfig::new("docs"));
    shamir
        .add_repo_as("app", cfg_secret, bob)
        .await
        .expect("add secret repo");

    ShamirDbHandler::new(Arc::new(shamir))
}

/// Write `n` rows into `app/main/items` as `alice` (the owner) so the
/// changelog has events to pull. Uses a transactional batch (one commit →
/// one changefeed event) via the direct `ShamirDb` API, mirroring
/// `changefeed_e2e.rs`. The journal writer is asynchronous, so we poll
/// until all `n` events are durable before returning.
async fn write_rows(handler: &ShamirDbHandler, n: usize) {
    let db = handler.db();
    let owner = Actor::User(principal64([0xAB; 16]));
    let (resolver, scope) = repo_scope_named(db, "app", "main", &["id", "v"]).await;
    for i in 0..n {
        let key_str = format!("k{i}");
        let mut batch = Batch::named("ins");
        batch.id(1);
        batch.scopes([scope.clone()]);
        batch.transactional();
        batch.insert(
            "i",
            insert("items")
                .rows([doc! {
                    "id" => key_str,
                    "v" => i as i64,
                }])
                .build(resolver.as_ref())
                .expect("insert builds"),
        );
        let resp = db
            .execute_as(owner.clone(), "app", &batch.build())
            .await
            .expect("fixture write should succeed");
        let result = resp
            .results
            .get(&OpSlot(0))
            .unwrap_or_else(|| panic!("write failed: {resp:?}"));
        assert!(
            !result.skipped && result.value.is_none() && result.records.len() == 1,
            "write failed: {resp:?}",
        );
    }

    // The journal writer is async (channel + background persist); poll
    // until all n events are durable, matching the pattern in
    // `changefeed_e2e.rs::commit_without_subscribers_succeeds`.
    for _ in 0..100 {
        if let Some(jr) = db
            .read_changelog_from_journal("app", "main", 0, 1000)
            .await
            .ok()
            .flatten()
        {
            if jr.events.len() >= n {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("journal did not durable-land {n} events in time");
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// 1. Deny without the `replicator` role → `bad_role`.
#[tokio::test]
async fn deny_without_replicator_role() {
    let handler = build_handler().await;
    let session = alice_plain_session();

    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Hello {
                proto_ver: 1,
                node_id: "follower-1".into(),
                capabilities: None,
            },
        )
        .await;

    match resp {
        ReplResponse::Error {
            leader_epoch,
            fault_code,
            ..
        } => {
            assert_eq!(leader_epoch, 1, "default epoch is 1");
            assert_eq!(
                fault_code,
                shamir_query_types::wire::WireFaultCode::AccessDenied,
                "wrong code"
            );
        }
        other => panic!("expected Error(bad_role), got: {other:?}"),
    }
}

/// 2. `Hello` with the `replicator` role advertises repos the caller can
/// read — `main` (owned by alice) but NOT `secret` (owned by bob).
#[tokio::test]
async fn hello_with_role_lists_accessible_repos() {
    let handler = build_handler().await;
    let session = alice_replicator_session();

    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Hello {
                proto_ver: 1,
                node_id: "follower-1".into(),
                capabilities: None,
            },
        )
        .await;

    let repos = match resp {
        ReplResponse::Hello {
            leader_epoch,
            repos,
        } => {
            assert_eq!(leader_epoch, 1);
            repos
        }
        other => panic!("expected Hello, got: {other:?}"),
    };

    // alice can read `main` but not `secret`.
    let main = repos
        .iter()
        .find(|r| r.repo == "main")
        .expect("main should be advertised");
    assert_eq!(main.db, "app");
    assert_eq!(main.journal_floor, 0);
    // No writes yet → current_version is 0 (or whatever the empty journal reports).
    assert!(
        repos.iter().all(|r| r.repo != "secret"),
        "secret repo must NOT be advertised to alice: {repos:?}",
    );
}

/// The Hello budget includes the full encoded response and outer envelope:
/// its exact frame-body size fits, while one byte less does not.
#[test]
fn hello_frame_budget_accounts_for_encoded_wrappers() {
    let repos = [ReplRepoInfo {
        db: "app".into(),
        repo: "main".into(),
        current_version: 0,
        journal_floor: 0,
        repo_lineage_id: None,
        history_epoch: None,
        gap_first: None,
        gap_through: None,
        schema_digest: Some("digest".into()),
        settled_version: Some(0),
        publications: Vec::new(),
        tables: Vec::new(),
    }];
    let size = hello_response_frame_size(1, &repos).expect("Hello response encodes");
    assert_eq!(hello_response_budget(1, &repos, size), Ok(()));
    assert_eq!(
        hello_response_budget(1, &repos, size - 1),
        Err(shamir_query_types::wire::WireFaultCode::ResultTooLarge)
    );
}

/// 3. `Pull` returns encoded changelog events after writes.
#[tokio::test]
async fn pull_returns_events_after_writes() {
    let handler = build_handler().await;
    write_rows(&handler, 3).await;

    let session = alice_replicator_session();
    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Pull {
                db: "app".into(),
                repo: "main".into(),
                from_version: 0,
                limit: 100,
                wait_ms: None,
                capabilities: None,
            },
        )
        .await;

    let (events, current_version, gap_at) = match resp {
        ReplResponse::Pull {
            leader_epoch,
            events,
            gap_at,
            current_version,
            ..
        } => {
            assert_eq!(leader_epoch, 1);
            (events, current_version, gap_at)
        }
        other => panic!("expected Pull, got: {other:?}"),
    };

    // Decode the numeric Pull event interior.
    let decoded: Vec<WireReplicatedEvent> = wire_decode(&events).expect("events should decode");
    assert!(!decoded.is_empty(), "pull should return at least one event");
    assert_eq!(decoded[0].repo, "main");
    assert!(
        current_version > 0,
        "current_version should be > 0 after writes, got {current_version}",
    );
    // No gap on a fresh journal.
    assert!(gap_at.is_none(), "no gap expected: {gap_at:?}");
}

/// A failed latest-state read after page selection returns an Error, not Pull.
#[tokio::test]
async fn pull_returns_read_error_when_head_read_fails() {
    let handler = build_handler().await;
    write_rows(&handler, 1).await;
    let response = FAIL_PULL_HEAD_READ
        .scope(true, async {
            handler
                .handle_repl(
                    &alice_replicator_session(),
                    ReplRequest::Pull {
                        db: "app".into(),
                        repo: "main".into(),
                        from_version: 0,
                        limit: 10,
                        wait_ms: None,
                        capabilities: None,
                    },
                )
                .await
        })
        .await;
    assert!(matches!(
        response,
        ReplResponse::Error {
            fault_code: shamir_query_types::wire::WireFaultCode::Internal,
            ..
        }
    ));
}

/// 4. `Pull` deny without a grant — `carol` has the `replicator` role but
/// does not own `app/main` → `denied_repo`.
#[tokio::test]
async fn pull_denied_without_grant() {
    let handler = build_handler().await;
    let session = carol_replicator_session();

    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Pull {
                db: "app".into(),
                repo: "main".into(),
                from_version: 0,
                limit: 100,
                wait_ms: None,
                capabilities: None,
            },
        )
        .await;

    match resp {
        ReplResponse::Error {
            leader_epoch,
            fault_code,
            ..
        } => {
            assert_eq!(leader_epoch, 1);
            assert_eq!(
                fault_code,
                shamir_query_types::wire::WireFaultCode::AccessDenied,
                "carol has no grant on main"
            );
        }
        other => panic!("expected Error(denied_repo), got: {other:?}"),
    }
}

/// 5. Long-poll on an empty tail returns promptly — does not hang.
///    `wait_ms = Some(200)` on a repo with no new events should return
///    within ~1s with an empty events vec.
#[tokio::test]
async fn long_poll_empty_tail_does_not_hang() {
    let handler = build_handler().await;
    let session = alice_replicator_session();

    // from_version = u64::MAX → guaranteed empty tail (no events that high).
    let start = Instant::now();
    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Pull {
                db: "app".into(),
                repo: "main".into(),
                from_version: u64::MAX,
                limit: 100,
                wait_ms: Some(200),
                capabilities: None,
            },
        )
        .await;
    let elapsed = start.elapsed();

    let events = match resp {
        ReplResponse::Pull {
            leader_epoch,
            events,
            ..
        } => {
            assert_eq!(leader_epoch, 1);
            events
        }
        other => panic!("expected Pull, got: {other:?}"),
    };

    // Decode to confirm emptiness.
    let decoded: Vec<WireReplicatedEvent> = wire_decode(&events).expect("events should decode");
    assert!(
        decoded.is_empty(),
        "no events expected at u64::MAX from_version",
    );

    // The poll budget was 200ms; allow generous headroom for scheduler
    // jitter but flag a real hang (> 5s).
    assert!(
        elapsed.as_secs() < 5,
        "long-poll took too long: {:?} (budget 200ms)",
        elapsed,
    );
}

/// 6. `leader_epoch` is carried on every `ReplResponse`. Handler built with
///    `with_leader_epoch(7)` → every reply carries `leader_epoch == 7`.
#[tokio::test]
async fn leader_epoch_carried_on_all_responses() {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    let owner = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo_as("app", cfg, owner).await.unwrap();
    let handler = ShamirDbHandler::new(Arc::new(shamir)).with_leader_epoch(7);

    let session = alice_replicator_session();

    // Hello carries epoch 7.
    let hello = handler
        .handle_repl(
            &session,
            ReplRequest::Hello {
                proto_ver: 1,
                node_id: "f".into(),
                capabilities: None,
            },
        )
        .await;
    match hello {
        ReplResponse::Hello { leader_epoch, .. } => assert_eq!(leader_epoch, 7),
        other => panic!("expected Hello, got: {other:?}"),
    }

    // Pull carries epoch 7.
    let pull = handler
        .handle_repl(
            &session,
            ReplRequest::Pull {
                db: "app".into(),
                repo: "main".into(),
                from_version: 0,
                limit: 10,
                wait_ms: None,
                capabilities: None,
            },
        )
        .await;
    match pull {
        ReplResponse::Pull { leader_epoch, .. } => assert_eq!(leader_epoch, 7),
        other => panic!("expected Pull, got: {other:?}"),
    }

    // Error carries epoch 7 too (carol has no grant).
    let carol = carol_replicator_session();
    let err = handler
        .handle_repl(
            &carol,
            ReplRequest::Pull {
                db: "app".into(),
                repo: "main".into(),
                from_version: 0,
                limit: 10,
                wait_ms: None,
                capabilities: None,
            },
        )
        .await;
    match err {
        ReplResponse::Error { leader_epoch, .. } => assert_eq!(leader_epoch, 7),
        other => panic!("expected Error, got: {other:?}"),
    }
}

/// 7. `proto_ver` upper-bound rejection: a `Hello` advertising
/// `CURRENT_REPL_PROTO_VER + 1` (an unrecognized, newer protocol) is
/// rejected with `proto_ver_unsupported`; a `Hello` at (or below) the
/// current version still succeeds normally.
#[tokio::test]
async fn proto_ver_upper_bound_reject_and_accept() {
    let handler = build_handler().await;
    let session = alice_replicator_session();

    // A newer, unrecognized proto_ver is rejected.
    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Hello {
                proto_ver: CURRENT_REPL_PROTO_VER + 1,
                node_id: "follower-1".into(),
                capabilities: None,
            },
        )
        .await;
    match resp {
        ReplResponse::Error {
            leader_epoch,
            fault_code,
            ..
        } => {
            assert_eq!(leader_epoch, 1, "default epoch is 1");
            assert_eq!(
                fault_code,
                shamir_query_types::wire::WireFaultCode::UnsupportedOperation,
                "wrong code"
            );
        }
        other => panic!("expected Error(proto_ver_unsupported), got: {other:?}"),
    }

    // The current proto_ver still succeeds normally.
    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Hello {
                proto_ver: CURRENT_REPL_PROTO_VER,
                node_id: "follower-1".into(),
                capabilities: None,
            },
        )
        .await;
    match resp {
        ReplResponse::Hello { leader_epoch, .. } => assert_eq!(leader_epoch, 1),
        other => panic!("expected Hello, got: {other:?}"),
    }

    // An OLDER proto_ver (e.g. 0) is also accepted (forward-compat).
    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Hello {
                proto_ver: 0,
                node_id: "follower-1".into(),
                capabilities: None,
            },
        )
        .await;
    match resp {
        ReplResponse::Hello { leader_epoch, .. } => assert_eq!(leader_epoch, 1),
        other => panic!("expected Hello, got: {other:?}"),
    }
}

/// S5c-X 2e: a repo covered by a `resync_required` downstream subscription
/// is refused at the serve entry with the typed code
/// `downstream_resync_required` (fail closed), while a repo without any
/// quarantine keeps being served.
#[tokio::test]
async fn pull_refused_with_downstream_resync_required() {
    let handler = build_handler().await;
    let db = handler.db();

    // Profile (Pull over app/main) + subscription on this node's catalogue,
    // then quarantine it exactly like the supervisor's terminal arm.
    let mut b = Batch::new();
    b.id(1);
    b.op(
        "crp",
        shamir_query_builder::ddl::replication_profile("prof_resync").stream(
            shamir_query_builder::ddl::repl_scope("app")
                .repo("main")
                .build(),
            shamir_query_types::admin::ReplDirection::Pull,
            shamir_query_types::admin::ReplMode::ReadOnly,
        ),
    );
    b.op(
        "cs",
        shamir_query_builder::ddl::subscription(
            "sub_resync",
            "tcp://leader:9000",
            "pub",
            "prof_resync",
        ),
    );
    db.execute("app", &b.try_build().expect("batch request encoding"))
        .await
        .expect("create profile+subscription");
    db.mark_subscription_resync_required("sub_resync", 100, 42)
        .await
        .unwrap();

    let session = alice_replicator_session();
    let resp = handler
        .handle_repl(
            &session,
            ReplRequest::Pull {
                db: "app".into(),
                repo: "main".into(),
                from_version: 0,
                limit: 10,
                wait_ms: None,
                capabilities: None,
            },
        )
        .await;
    match resp {
        ReplResponse::Error { fault_code, .. } => {
            assert_eq!(
                fault_code,
                shamir_query_types::wire::WireFaultCode::ResyncRequired
            );
        }
        other => panic!("expected Error(downstream_resync_required), got {other:?}"),
    }
}

/// A successful leader Pull records only its authorized, existing repo in
/// the production snapshot source, using the request's durable bookmark.
#[tokio::test]
async fn pull_records_leader_stream_metrics_for_authorized_repo() {
    let db_name = "leader_metrics_bridge_db";
    // RepoConfig's default write store is `main`; the unique db keeps the
    // stream label isolated from other tests without a non-default repo name.
    let repo_name = "main";
    let owner = Actor::User(principal64([0xAB; 16]));
    let shamir = ShamirDb::init_memory().await.expect("init db");
    shamir
        .create_db_as(db_name, owner.clone())
        .await
        .expect("create db");
    let config = RepoConfig::new(repo_name, BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("items"));
    shamir
        .add_repo_as(db_name, config, owner.clone())
        .await
        .expect("create repo");

    let (resolver, scope) = repo_scope_named(&shamir, db_name, repo_name, &["id"]).await;
    let mut batch = Batch::named("metrics_bridge_insert");
    batch.scopes([scope]);
    batch.transactional();
    batch.insert(
        "insert_item",
        insert("items")
            .rows([doc! {
                "id" => "metrics-bridge-item"
            }])
            .build(resolver.as_ref())
            .expect("insert builds"),
    );
    shamir
        .execute_as(owner.clone(), db_name, &batch.build())
        .await
        .expect("commit fixture row");

    let handler = ShamirDbHandler::new(Arc::new(shamir));

    // A denied key must not be registered as a leader stream.
    let denied = handler
        .handle_repl(
            &carol_replicator_session(),
            ReplRequest::Pull {
                db: db_name.into(),
                repo: repo_name.into(),
                from_version: 1,
                limit: 10,
                wait_ms: None,
                capabilities: None,
            },
        )
        .await;
    assert!(matches!(
        denied,
        ReplResponse::Error {
            fault_code: shamir_query_types::wire::WireFaultCode::AccessDenied,
            ..
        }
    ));
    assert!(shamir_sync::replication::replication_metrics_snapshot()
        .iter()
        .all(|snapshot| snapshot.db != db_name || snapshot.repo != repo_name));

    // Long-poll through the production handler until committed events are
    // durable. from_version=1 reports bookmark 0, so this Pull must not set
    // a receipt timestamp even though it returns the latest event.
    let first = handler
        .handle_repl(
            &alice_replicator_session(),
            ReplRequest::Pull {
                db: db_name.into(),
                repo: repo_name.into(),
                from_version: 1,
                limit: 10,
                wait_ms: Some(5_000),
                capabilities: None,
            },
        )
        .await;
    let (current_version, events) = match first {
        ReplResponse::Pull {
            current_version,
            events,
            ..
        } => (current_version, events),
        other => panic!("expected Pull with durable events, got {other:?}"),
    };
    assert!(
        current_version > 0,
        "fixture commits should advance the version"
    );
    let pulled: Vec<WireReplicatedEvent> = wire_decode(&events).expect("decode Pull events");
    assert!(
        pulled
            .iter()
            .any(|event| event.commit_version == current_version),
        "Pull served the latest event, whose receipt is still unacknowledged"
    );

    let snapshots = shamir_sync::replication::replication_metrics_snapshot();
    let first_snapshot = snapshots
        .iter()
        .find(|snapshot| snapshot.db == db_name && snapshot.repo == repo_name)
        .expect("authorized leader Pull registered its snapshot");
    assert_eq!(first_snapshot.state_code, StreamState::Stopped.code());
    assert_eq!(
        first_snapshot.lag_versions, 0,
        "completed request does not retain leader lag"
    );
    assert_eq!(
        first_snapshot.last_receipt_ns, 0,
        "bookmark zero is not receipt progress"
    );

    // Only the next request acknowledges the returned events. Its bookmark
    // equals current_version, so it clears lag and starts the receipt clock.
    let acknowledged = handler
        .handle_repl(
            &alice_replicator_session(),
            ReplRequest::Pull {
                db: db_name.into(),
                repo: repo_name.into(),
                from_version: current_version.saturating_add(1),
                limit: 10,
                wait_ms: None,
                capabilities: None,
            },
        )
        .await;
    match acknowledged {
        ReplResponse::Pull {
            current_version: observed,
            events,
            ..
        } => {
            assert_eq!(observed, current_version);
            let events: Vec<WireReplicatedEvent> = wire_decode(&events).expect("decode empty Pull");
            assert!(events.is_empty(), "all events were acknowledged");
        }
        other => panic!("expected successful acknowledgment Pull, got {other:?}"),
    }

    let snapshots = shamir_sync::replication::replication_metrics_snapshot();
    let snapshot = snapshots
        .iter()
        .find(|snapshot| snapshot.db == db_name && snapshot.repo == repo_name)
        .expect("acknowledged leader Pull retained its snapshot");
    assert_eq!(snapshot.state_code, StreamState::Stopped.code());
    assert_eq!(snapshot.lag_versions, 0, "durable bookmark caught up");
    assert_ne!(
        snapshot.last_receipt_ns, 0,
        "bookmark advance gets an observation timestamp"
    );
}

/// `(account, follower id)` of every follower's hold in force, sorted.
async fn followers_holding(instance: &RepoInstance) -> Vec<(String, String)> {
    let holds = instance.journal_holds().await.unwrap();
    let mut followers: Vec<(String, String)> = holds
        .into_iter()
        .filter_map(|hold| hold.follower)
        .map(|follower| (follower.user, follower.follower_id))
        .collect();
    followers.sort();
    followers
}

/// A journal hold belongs to the account that pulled and the follower it
/// named: another account naming the same follower, or the same account's
/// other follower, leaves it alone.
#[tokio::test]
async fn a_pull_changes_only_the_journal_hold_of_its_own_follower() {
    let handler = build_handler().await;
    write_rows(&handler, 3).await;
    let instance = handler
        .db()
        .get_db("app")
        .unwrap()
        .get_repo("main")
        .unwrap();
    let owner = alice_replicator_session();
    let other = Session::new(
        [0xEF; 16],
        "operator".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    );
    let pull = |follower: &str, from_version: u64| ReplRequest::Pull {
        db: "app".into(),
        repo: "main".into(),
        from_version,
        limit: 100,
        wait_ms: None,
        capabilities: Some(vec![format!("{REPL_CAP_FOLLOWER_PREFIX}{follower}@node")]),
    };
    let alice = |id: &str| ("alice".to_owned(), id.to_owned());

    handler.handle_repl(&owner, pull("aa", 0)).await;
    assert_eq!(followers_holding(&instance).await, [alice("aa")]);
    handler.handle_repl(&other, pull("aa", 999)).await;
    assert_eq!(followers_holding(&instance).await, [alice("aa")]);
    handler.handle_repl(&owner, pull("bb", 1)).await;
    assert_eq!(
        followers_holding(&instance).await,
        [alice("aa"), alice("bb")]
    );
    handler.handle_repl(&owner, pull("aa", 999)).await;
    assert_eq!(followers_holding(&instance).await, [alice("bb")]);
}

/// Replaces the stored schema of `app/{repo}/{table}`.
async fn store_schema(handler: &ShamirDbHandler, repo: &str, table: &str, schema: QueryValue) {
    let store = handler.db().system_store();
    let mut row = store
        .load_table_record("app", repo, table)
        .await
        .expect("catalogue read")
        .expect("table row");
    if let QueryValue::Map(fields) = &mut row {
        fields.insert("schema".to_string(), schema);
    }
    store.save_table_meta(&row).await.expect("catalogue write");
}

async fn hello_digests(handler: &ShamirDbHandler) -> Vec<(String, Option<String>)> {
    let request = ReplRequest::Hello {
        proto_ver: 1,
        node_id: "follower-1".into(),
        capabilities: None,
    };
    match handler
        .handle_repl(&alice_replicator_session(), request)
        .await
    {
        ReplResponse::Hello { repos, .. } => repos
            .into_iter()
            .map(|info| (info.repo, info.schema_digest))
            .collect(),
        other => panic!("expected Hello, got {other:?}"),
    }
}

/// A rule that a seed cannot carry is part of the live digest; a repository
/// whose schema cannot be read is left out without failing the Hello.
#[tokio::test]
async fn hello_covers_every_rule_and_omits_only_the_broken_repo() {
    let handler = build_handler().await;
    let other =
        RepoConfig::new("other", BoxRepoFactory::in_memory()).add_table(TableConfig::new("things"));
    handler
        .db()
        .add_repo_as("app", other, Actor::User(principal64([0xAB; 16])))
        .await
        .expect("add other repo");
    repo_scope_named(handler.db(), "app", "main", &["v"]).await;
    let instance = handler
        .db()
        .get_db("app")
        .and_then(|db| db.get_repo("main"))
        .expect("main repo");
    let manager = instance.repo_interner().await.expect("repo interner");
    let interner = manager.get().await.expect("interner");
    let field = interner.get_ind("v").expect("field").id() as i64;
    let plain = hello_digests(&handler).await;

    let mut rule = new_map();
    rule.insert(
        "path".to_string(),
        QueryValue::List(vec![QueryValue::Int(field)]),
    );
    rule.insert("type".to_string(), QueryValue::Str("int".into()));
    rule.insert("default".to_string(), QueryValue::Int(7));
    let schema = QueryValue::List(vec![QueryValue::Map(rule)]);
    store_schema(&handler, "main", "items", schema).await;
    store_schema(&handler, "other", "things", QueryValue::Int(1)).await;

    let after = hello_digests(&handler).await;
    let names: Vec<&str> = after.iter().map(|(repo, _)| repo.as_str()).collect();
    assert_eq!(names, ["main"]);
    let before = plain.iter().find(|(repo, _)| repo == "main").expect("main");
    assert_ne!(after[0].1, before.1);
}
