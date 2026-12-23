use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::tx::release_interactive_tx_locks;
use shamir_db::storage::types::RecordKey;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::wire::admin::cancel_tx;
use shamir_query_types::admin::activity::CancelOutcome;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_sync::durability::tx_cancel::TxParkedState;
use shamir_test_diag::FlakeGuard;
use shamir_tx::LockMode;
use tokio::sync::{oneshot, Notify};

use crate::db_handler::activity::CancelPauseTarget;
use crate::db_handler::handler::ShamirDbHandler;
use crate::tx_registry::{InteractiveTx, TxAbortRelease};
use crate::version::CURRENT_QUERY_LANG_VERSION;

const TIMEOUT: Duration = Duration::from_secs(120);

fn session(user: u8, sid: u8, superuser: bool) -> Session {
    let mut session = Session::new(
        [user; 16],
        format!("user-{user}"),
        SessionPermissions::new(superuser, false, Vec::new()),
        TransportKind::Tcp,
        BindingMode::None,
        [0; 32],
        1_000,
    );
    session.session_id = [sid; 32];
    session
}

async fn fixture() -> (Arc<ShamirDb>, ShamirDbHandler, Actor) {
    let owner = Actor::User(principal64([1; 16]));
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db_as("app", owner.clone()).await.unwrap();
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
        owner.clone(),
    )
    .await
    .unwrap();
    let db = Arc::new(db);
    let handler = ShamirDbHandler::new(Arc::clone(&db));
    (db, handler, owner)
}

async fn parked(handler: &ShamirDbHandler, db: &ShamirDb, owner: &Actor, who: &Session) -> u64 {
    let (tx, snapshot, repo) = db
        .tx_begin_as(owner.clone(), "app", "main", "snapshot")
        .await
        .unwrap();
    let id = tx.tx_id.0;
    handler
        .tx_registry()
        .register_activity(
            id,
            InteractiveTx::new(
                tx,
                snapshot,
                who.session_id,
                who.user_id,
                "app".into(),
                "main".into(),
                Duration::from_secs(3_600),
                handler.tx_abort_release("app", "main"),
            )
            .with_bound_repo(repo),
            who.activity_handle(),
            Arc::from(who.username.as_str()),
        )
        .unwrap();
    id
}

async fn wire_cancel(handler: &ShamirDbHandler, caller: &Session, id: u64) -> DbResponse {
    let mut batch = Batch::new();
    batch.op("cancel", cancel_tx(id));
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: batch.build(),
    };
    let bytes = wire_encode(&request).unwrap();
    let result = tokio::time::timeout(
        TIMEOUT,
        handler.handle(caller, &bytes, &ConnectionServices::without_push(0)),
    )
    .await
    .expect("cancel dispatch timed out")
    .unwrap();
    wire_decode(&result).unwrap()
}

/// The busy reread compares identities, unlike the separately exercised idle removal path.
#[tokio::test]
async fn busy_reread_of_substituted_open_transaction_answers_finished() {
    let diag = FlakeGuard::with_watchdog(
        "busy_reread_of_substituted_open_transaction_answers_finished",
        TIMEOUT,
    );
    tokio::time::timeout(TIMEOUT, async {
        let (db, base, owner_actor) = fixture().await;
        let owner = session(1, 1, false);
        let caller = session(2, 2, true);
        let id = parked(&base, &db, &owner_actor, &owner).await;
        let original = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        let ctx_guard = original.ctx().lock().await;
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = base.clone().with_cancel_authorized_pause(
            CancelPauseTarget::Transaction,
            id,
            Arc::clone(&reached),
            Arc::clone(&resume),
        );
        let task_handler = handler.clone();
        let task = tokio::spawn(async move { wire_cancel(&task_handler, &caller, id).await });
        reached.wait().await;
        assert!(matches!(
            base.tx_registry().remove_identity(id, &original),
            TxParkedState::Open(removed) if Arc::ptr_eq(&removed, &original)
        ));
        let (substitute_ctx, substitute_snapshot, _) = db
            .tx_begin_as(owner_actor, "app", "main", "snapshot")
            .await
            .unwrap();
        let replacement = InteractiveTx::new(
            substitute_ctx,
            substitute_snapshot,
            owner.session_id,
            owner.user_id,
            "app".into(),
            "main".into(),
            std::time::Duration::from_secs(3_600),
            base.tx_abort_release("app", "main"),
        );
        base.tx_registry()
            .register_activity(
                id,
                replacement,
                owner.activity_handle(),
                Arc::from(owner.username.as_str()),
            )
            .expect("same handle is available after replacing the original entry");
        let substitute = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        assert!(!Arc::ptr_eq(&original, &substitute));
        resume.wait().await;
        assert!(matches!(
            task.await.unwrap(),
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::AlreadyFinished
            }
        ));
        assert!(Arc::ptr_eq(
            &substitute,
            &base.tx_registry().get_owned(id, &owner.session_id).unwrap()
        ));
        drop(ctx_guard);
        assert!(matches!(
            base.tx_execute(
                &owner,
                crate::version::CURRENT_QUERY_LANG_VERSION,
                "app",
                id,
                Batch::new().build(),
            )
            .await,
            DbResponse::TxBatch { .. }
        ));
    })
    .await
    .expect("busy substituted identity scenario timed out");
    diag.mark("busy substituted identity answered already_finished");
}

/// The busy reread must distinguish a different committing transaction under the same handle.
#[tokio::test]
async fn busy_reread_of_different_committing_transaction_answers_finished() {
    let diag = FlakeGuard::with_watchdog(
        "busy_reread_of_different_committing_transaction_answers_finished",
        TIMEOUT,
    );
    tokio::time::timeout(TIMEOUT, async {
        let (db, base, owner_actor) = fixture().await;
        let owner = session(1, 1, false);
        let caller = session(2, 2, true);
        let id = parked(&base, &db, &owner_actor, &owner).await;
        let tx = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        let ctx_guard = tx.ctx().lock().await;
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = base.clone().with_cancel_authorized_pause(
            CancelPauseTarget::Transaction,
            id,
            Arc::clone(&reached),
            Arc::clone(&resume),
        );
        let task_handler = handler.clone();
        let task = tokio::spawn(async move { wire_cancel(&task_handler, &caller, id).await });
        reached.wait().await;
        let committing = base.tx_registry().begin_commit(id, &tx).unwrap();
        drop(committing);
        let (replacement_ctx, replacement_snapshot, _) = db
            .tx_begin_as(owner_actor.clone(), "app", "main", "snapshot")
            .await
            .unwrap();
        let replacement = InteractiveTx::new(
            replacement_ctx,
            replacement_snapshot,
            owner.session_id,
            owner.user_id,
            "app".into(),
            "main".into(),
            std::time::Duration::from_secs(3_600),
            base.tx_abort_release("app", "main"),
        );
        base.tx_registry()
            .register_activity(
                id,
                replacement,
                owner.activity_handle(),
                Arc::from(owner.username.as_str()),
            )
            .expect("same handle is available after commit guard drop");
        let second = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        let second_committing = base.tx_registry().begin_commit(id, &second).unwrap();
        resume.wait().await;
        assert!(matches!(
            task.await.unwrap(),
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::AlreadyFinished
            }
        ));
        assert!(matches!(
            base.tx_registry().peek(id),
            TxParkedState::Committing(_)
        ));
        drop(second_committing);
        drop(second);
        drop(ctx_guard);
    })
    .await
    .expect("busy committing identity scenario timed out");
    diag.mark("different committing identity answered already_finished");
}

async fn replacement(
    db: &shamir_db::ShamirDb,
    actor: &Actor,
    owner: &shamir_connect::server::session::Session,
    release_count: Arc<AtomicUsize>,
    finished: Option<oneshot::Sender<()>>,
) -> InteractiveTx {
    let (ctx, snapshot, repo) = db
        .tx_begin_as(actor.clone(), "app", "main", "snapshot")
        .await
        .unwrap();
    let table = db.get_table("app", "main", "items").await.unwrap();
    let token = table.table_token();
    let mvcc = table.mvcc_store_for_test().unwrap();
    let key = RecordKey::from_slice(b"replacement-key1");
    ctx.record_locked_key(token, key.clone());
    mvcc.lock_key(
        key,
        ctx.tx_id.0,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(Notify::new()),
        LockMode::Exclusive,
    )
    .await
    .unwrap();
    let bound = repo.core().clone();
    let finished = Arc::new(Mutex::new(finished));
    let release: TxAbortRelease = Arc::new(move |ctx| {
        let release_count = Arc::clone(&release_count);
        let finished = Arc::clone(&finished);
        let core = bound.clone();
        Box::pin(async move {
            release_count.fetch_add(1, Ordering::SeqCst);
            release_interactive_tx_locks(&ctx, &core).await;
            if let Some(finished) = finished.lock().unwrap().take() {
                let _ = finished.send(());
            }
        })
    });
    InteractiveTx::new(
        ctx,
        snapshot,
        owner.session_id,
        owner.user_id,
        "app".into(),
        "main".into(),
        Duration::from_secs(3_600),
        release,
    )
    .with_bound_repo(repo)
}

/// Old identity-less by-handle removal sees the replacement, removes/releases it, and returns Cancelled, rather than AlreadyFinished with the replacement retained.
#[tokio::test]
async fn idle_removal_of_substituted_open_transaction_answers_finished_and_keeps_replacement() {
    let diag = FlakeGuard::with_watchdog(
        "idle_removal_of_substituted_open_transaction_answers_finished_and_keeps_replacement",
        TIMEOUT,
    );
    tokio::time::timeout(TIMEOUT, async {
        let (db, base, owner_actor) = fixture().await;
        let owner = session(1, 1, false);
        let caller = session(2, 2, true);
        let id = parked(&base, &db, &owner_actor, &owner).await;
        let original = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = base.clone().with_cancel_authorized_pause(
            CancelPauseTarget::Transaction,
            id,
            Arc::clone(&reached),
            Arc::clone(&resume),
        );
        let task_handler = handler.clone();
        let task = tokio::spawn(async move { wire_cancel(&task_handler, &caller, id).await });
        reached.wait().await;
        assert!(original.ctx().try_lock().is_ok());
        assert!(matches!(
            base.tx_registry().remove_identity(id, &original),
            TxParkedState::Open(removed) if Arc::ptr_eq(&removed, &original)
        ));
        let release_count = Arc::new(AtomicUsize::new(0));
        let table = db.get_table("app", "main", "items").await.unwrap();
        let mvcc = table.mvcc_store_for_test().unwrap();
        let baseline = mvcc.locks_len();
        let (finished_tx, finished_rx) = oneshot::channel();
        base.tx_registry()
            .register_activity(
                id,
                replacement(
                    &db,
                    &owner_actor,
                    &owner,
                    Arc::clone(&release_count),
                    Some(finished_tx),
                )
                .await,
                owner.activity_handle(),
                Arc::from(owner.username.as_str()),
            )
            .expect("the handle was removed before its replacement was registered");
        let current = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        assert!(!Arc::ptr_eq(&original, &current));
        assert_eq!(mvcc.locks_len(), baseline + 1);
        resume.wait().await;
        assert!(matches!(
            task.await.unwrap(),
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::AlreadyFinished
            }
        ));
        assert!(Arc::ptr_eq(
            &current,
            &base.tx_registry().get_owned(id, &owner.session_id).unwrap()
        ));
        assert_eq!(release_count.load(Ordering::SeqCst), 0);
        assert_eq!(mvcc.locks_len(), baseline + 1);
        assert!(matches!(
            base.tx_execute(
                &owner,
                CURRENT_QUERY_LANG_VERSION,
                "app",
                id,
                Batch::new().build(),
            )
            .await,
            DbResponse::TxBatch { .. }
        ));
        assert_eq!(mvcc.locks_len(), baseline + 1);
        assert_eq!(release_count.load(Ordering::SeqCst), 0);
        // Release the replacement through its own abort release, as the cancel
        // path would: a plain rollback does not run that callback.
        let TxParkedState::Open(removed) = base.tx_registry().remove_identity(id, &current) else {
            panic!("expected removal of the replacement open transaction");
        };
        let mut ctx_guard = removed.ctx().lock().await;
        let replacement_ctx = ctx_guard.take().expect("replacement context");
        drop(ctx_guard);
        let release = Arc::clone(removed.abort_release());
        release(replacement_ctx).await;
        tokio::time::timeout(TIMEOUT, finished_rx)
            .await
            .expect("replacement release callback timed out")
            .expect("replacement release callback completion sender dropped");
        assert_eq!(release_count.load(Ordering::SeqCst), 1);
        assert_eq!(mvcc.locks_len(), baseline);
    })
    .await
    .expect("idle substituted identity scenario timed out");
    diag.mark("idle open replacement identity preserved");
}

/// Old identity-less by-handle removal removes a matching Committing handle instead of reporting AlreadyCommitting and preserving it.
#[tokio::test]
async fn idle_removal_of_same_committing_transaction_answers_committing() {
    let diag = FlakeGuard::with_watchdog(
        "idle_removal_of_same_committing_transaction_answers_committing",
        TIMEOUT,
    );
    tokio::time::timeout(TIMEOUT, async {
        let (db, base, owner_actor) = fixture().await;
        let owner = session(1, 1, false);
        let caller = session(2, 2, true);
        let id = parked(&base, &db, &owner_actor, &owner).await;
        let tx = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = base.clone().with_cancel_authorized_pause(
            CancelPauseTarget::Transaction,
            id,
            Arc::clone(&reached),
            Arc::clone(&resume),
        );
        let task_handler = handler.clone();
        let task = tokio::spawn(async move { wire_cancel(&task_handler, &caller, id).await });
        reached.wait().await;
        assert!(tx.ctx().try_lock().is_ok());
        let commit = base.tx_registry().begin_commit(id, &tx).unwrap();
        resume.wait().await;
        assert!(matches!(
            task.await.unwrap(),
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::AlreadyCommitting
            }
        ));
        assert!(matches!(
            base.tx_registry().peek(id),
            TxParkedState::Committing(current) if Arc::ptr_eq(&current, &tx)
        ));
        assert!(tx.ctx().lock().await.is_some());
        drop(commit);
    })
    .await
    .expect("same committing identity scenario timed out");
    diag.mark("matching committing identity retained");
}

/// Old identity-less by-handle removal removes another transaction's Committing entry instead of preserving it.
#[tokio::test]
async fn idle_removal_of_different_committing_transaction_answers_finished() {
    let diag = FlakeGuard::with_watchdog(
        "idle_removal_of_different_committing_transaction_answers_finished",
        TIMEOUT,
    );
    tokio::time::timeout(TIMEOUT, async {
        let (db, base, owner_actor) = fixture().await;
        let owner = session(1, 1, false);
        let caller = session(2, 2, true);
        let id = parked(&base, &db, &owner_actor, &owner).await;
        let original = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = base.clone().with_cancel_authorized_pause(
            CancelPauseTarget::Transaction,
            id,
            Arc::clone(&reached),
            Arc::clone(&resume),
        );
        let task_handler = handler.clone();
        let task = tokio::spawn(async move { wire_cancel(&task_handler, &caller, id).await });
        reached.wait().await;
        assert!(original.ctx().try_lock().is_ok());
        assert!(matches!(
            base.tx_registry().remove_identity(id, &original),
            TxParkedState::Open(removed) if Arc::ptr_eq(&removed, &original)
        ));
        let table = db.get_table("app", "main", "items").await.unwrap();
        let mvcc = table.mvcc_store_for_test().unwrap();
        let baseline = mvcc.locks_len();
        let release_count = Arc::new(AtomicUsize::new(0));
        base.tx_registry()
            .register_activity(
                id,
                replacement(&db, &owner_actor, &owner, Arc::clone(&release_count), None).await,
                owner.activity_handle(),
                Arc::from(owner.username.as_str()),
            )
            .expect("replacement registration");
        let current = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        let commit = base.tx_registry().begin_commit(id, &current).unwrap();
        resume.wait().await;
        assert!(matches!(
            task.await.unwrap(),
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::AlreadyFinished
            }
        ));
        assert!(matches!(
            base.tx_registry().peek(id),
            TxParkedState::Committing(other) if Arc::ptr_eq(&other, &current)
        ));
        assert!(current.ctx().lock().await.is_some());
        assert_eq!(mvcc.locks_len(), baseline + 1);
        assert_eq!(release_count.load(Ordering::SeqCst), 0);
        drop(commit);
    })
    .await
    .expect("different committing identity scenario timed out");
    diag.mark("different committing identity preserved");
}
/// Old identity-less by-handle removal may race after the entry is gone; it must not re-release, return Cancelled, or panic. The expected AlreadyFinished and exactly-once callback detect those errors.
#[tokio::test]
async fn idle_removal_after_original_is_gone_answers_finished_and_releases_once() {
    let diag = FlakeGuard::with_watchdog(
        "idle_removal_after_original_is_gone_answers_finished_and_releases_once",
        TIMEOUT,
    );
    tokio::time::timeout(TIMEOUT, async {
        let (db, base, owner_actor) = fixture().await;
        let owner = session(1, 1, false);
        let caller = session(2, 2, true);
        let table = db.get_table("app", "main", "items").await.unwrap();
        let mvcc = table.mvcc_store_for_test().unwrap();
        let baseline = mvcc.locks_len();
        let key = RecordKey::from_slice(&[0x47; 16]);
        let (ctx, snapshot, _) = db
            .tx_begin_as(owner_actor.clone(), "app", "main", "snapshot")
            .await
            .unwrap();
        ctx.record_locked_key(table.table_token(), key.clone());
        mvcc.lock_key(
            key,
            ctx.tx_id.0,
            Arc::new(AtomicBool::new(false)),
            Arc::new(Notify::new()),
            LockMode::Exclusive,
        )
        .await
        .unwrap();
        let id = ctx.tx_id.0;
        let count = Arc::new(AtomicUsize::new(0));
        let (finished_tx, finished_rx) = oneshot::channel();
        let original_tx = InteractiveTx::new(
            ctx,
            snapshot,
            owner.session_id,
            owner.user_id,
            "app".into(),
            "main".into(),
            Duration::from_secs(3_600),
            {
                let release_count = Arc::clone(&count);
                let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
                let core = repo.core().clone();
                let finished = Arc::new(Mutex::new(Some(finished_tx)));
                Arc::new(move |ctx| {
                    let release_count = Arc::clone(&release_count);
                    let finished = Arc::clone(&finished);
                    let core = core.clone();
                    Box::pin(async move {
                        release_count.fetch_add(1, Ordering::SeqCst);
                        release_interactive_tx_locks(&ctx, &core).await;
                        if let Some(finished) = finished.lock().unwrap().take() {
                            let _ = finished.send(());
                        }
                    })
                })
            },
        );
        base.tx_registry()
            .register_activity(
                id,
                original_tx,
                owner.activity_handle(),
                Arc::from(owner.username.as_str()),
            )
            .expect("register original locked transaction");
        let original = base.tx_registry().get_owned(id, &owner.session_id).unwrap();
        assert_eq!(mvcc.locks_len(), baseline + 1);

        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = base.clone().with_cancel_authorized_pause(
            CancelPauseTarget::Transaction,
            id,
            Arc::clone(&reached),
            Arc::clone(&resume),
        );
        let task_handler = handler.clone();
        let task = tokio::spawn(async move { wire_cancel(&task_handler, &caller, id).await });
        reached.wait().await;
        assert!(original.ctx().try_lock().is_ok());
        let TxParkedState::Open(removed) = base.tx_registry().remove_identity(id, &original) else {
            panic!("expected removal of original open transaction");
        };
        assert!(Arc::ptr_eq(&removed, &original));
        let mut ctx_guard = removed.ctx().lock().await;
        let ctx = ctx_guard.take().expect("removed transaction context");
        drop(ctx_guard);
        let release = Arc::clone(removed.abort_release());
        release(ctx).await;
        tokio::time::timeout(TIMEOUT, finished_rx)
            .await
            .expect("abort release completion timed out")
            .expect("abort release completion sender dropped");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(mvcc.locks_len(), baseline);
        drop(original);
        resume.wait().await;
        assert!(matches!(
            task.await.unwrap(),
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::AlreadyFinished
            }
        ));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(mvcc.locks_len(), baseline);
        drop(removed);
    })
    .await
    .expect("gone identity scenario timed out");
    diag.mark("gone original released exactly once after already-finished response");
}
