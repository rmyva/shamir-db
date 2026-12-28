//! Exact caller-budget regression and existing abort-branch preservation.
//!
//! The seam under test is the interactive-tx context wait inside `tx_execute`:
//! the entry check reads `remaining_lifetime()` BEFORE the context lock, and
//! the engine deadline cap is minted from `it.remaining_lifetime()` AFTER the
//! lock. For the by-condition writes, the table layer's statement pause seam
//! (`StatementPause`, test-util only) parks the scan INSIDE the admitted
//! statement — before its first-chunk deadline check — so the test can
//! expire the budget DURING statement execution: the cooperative deadline
//! cut (`BatchError::ExecutionTimedOut` → wire `timeout`) fires inside the
//! statement, never the pre-statement `tx_expired` entry refusal.

use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_engine_table::StatementPause;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::filter::lte as filter_lte;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::{delete, insert, update};
use shamir_query_types::batch::{BatchLimits, BatchRequest};
use shamir_query_types::read::{FieldId, ScopeTable};

use crate::db_handler::declare_live_scopes;
use crate::db_handler::handler::TxBudgetSeams;
use crate::db_handler::handler::{DbResponse, ShamirDbHandler};
use crate::tx_registry::{InteractiveTx, TxRegistryError};
use crate::version::CURRENT_QUERY_LANG_VERSION;

fn alice_session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(true, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

async fn open_db() -> (ShamirDb, Actor) {
    let session = alice_session();
    let db = ShamirDb::init_memory().await.expect("init memory database");
    let owner = Actor::User(principal64(session.user_id));
    db.create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
        owner.clone(),
    )
    .await
    .expect("add repo");
    (db, owner)
}

async fn fixture(lifetime: Duration) -> (ShamirDbHandler, Session, u64) {
    let session = alice_session();
    let (db, owner) = open_db().await;
    let (tx, snapshot, _) = db
        .tx_begin_as(owner, "app", "main", "snapshot")
        .await
        .expect("begin real transaction");
    let handle = tx.tx_id.0;
    // Freeze before constructing the handle, not after a wall-clock gap.
    tokio::time::pause();
    let handler = ShamirDbHandler::new(Arc::new(db));
    handler
        .tx_registry
        .register(
            handle,
            InteractiveTx::new(
                tx,
                snapshot,
                session.session_id,
                session.user_id,
                "app".into(),
                "main".into(),
                lifetime,
                handler.tx_abort_release("app", "main"),
            ),
        )
        .expect("park transaction");
    (handler, session, handle)
}

/// Fixture whose snapshot opens over MANY pre-seeded rows: the by-condition
/// write the test admits is a real multi-row statement over data the snapshot
/// already sees, not an empty match. `pause` arms the handler's tx-budget
/// seams (statement pause + tokio-following deadline clock).
async fn seeded_fixture(
    lifetime: Duration,
    rows: i64,
    pause: Arc<StatementPause>,
) -> (
    ShamirDbHandler,
    Session,
    u64,
    Rc<dyn FieldResolver>,
    ScopeTable,
) {
    let session = alice_session();
    let (db, owner) = open_db().await;
    let (resolver, scope) = repo_scope(&db, "main", &["id", "v"]).await;

    // Seed BEFORE the snapshot opens, so the tx's reads of `items` see every
    // row deterministically.
    let mut seed = Batch::new();
    seed.scopes([scope.clone()]);
    // One multi-row insert: a batch takes a limited number of operations.
    let op = insert("items")
        .rows((0..rows).map(|i| doc! { "id" => i, "v" => 1_i64 }))
        .build(resolver.as_ref())
        .expect("seed insert builds");
    seed.insert("seed", op);
    db.execute_as(Actor::System, "app", &seed.build())
        .await
        .expect("seed rows");

    let (tx, snapshot, _) = db
        .tx_begin_as(owner, "app", "main", "snapshot")
        .await
        .expect("begin real transaction");
    let handle = tx.tx_id.0;
    // Freeze before constructing the handle, not after a wall-clock gap.
    tokio::time::pause();
    let handler = ShamirDbHandler::new(Arc::new(db)).with_tx_budget_seams(TxBudgetSeams {
        statement_pause: Some(pause),
        tokio_deadline_clock: true,
    });
    handler
        .tx_registry
        .register(
            handle,
            InteractiveTx::new(
                tx,
                snapshot,
                session.session_id,
                session.user_id,
                "app".into(),
                "main".into(),
                lifetime,
                handler.tx_abort_release("app", "main"),
            ),
        )
        .expect("park transaction");
    (handler, session, handle, resolver, scope)
}

fn read(limits: BatchLimits) -> BatchRequest {
    let mut batch = Batch::new();
    batch.limits(limits);
    batch
        .try_query("read", Query::from("items"))
        .expect("query registers");
    batch.build()
}

async fn execute(
    handler: &ShamirDbHandler,
    session: &Session,
    handle: u64,
    mut batch: BatchRequest,
) -> DbResponse {
    declare_live_scopes(handler.db(), "app", &mut batch).await;
    handler
        .tx_execute(session, CURRENT_QUERY_LANG_VERSION, "app", handle, batch)
        .await
}

/// Drive `call` to the statement seam and expire the budget THERE. The
/// rendezvous comes first: `tokio::select!` with the call itself means a
/// handler that finished (or never parked) before the rendezvous is a LOUD
/// panic, never a silent pass; once the statement is parked on the seam it
/// stays parked (second barrier phase) for the whole `advance`, so the clock
/// cannot move before the statement stands inside its scan. Grab the tx
/// handle BEFORE calling this: after the cut the registry entry is gone.
async fn drive_to_statement_seam_and_expire<F>(
    pause: &StatementPause,
    lifetime: Duration,
    call: &mut Pin<Box<F>>,
) where
    F: Future<Output = DbResponse>,
{
    tokio::select! {
        () = pause.wait_in_statement() => {}
        outcome = call.as_mut() => {
            panic!("the write finished before the rendezvous: {outcome:?}")
        }
    }
    tokio::time::advance(lifetime).await;
}

/// Release the parked statement and await its reply. After the advance the
/// deadline is expired, so the scan's own (pre-existing) deadline check cuts
/// the batch inside the statement.
async fn resume_and_finish<F>(pause: &StatementPause, call: &mut Pin<Box<F>>) -> DbResponse
where
    F: Future<Output = DbResponse>,
{
    let (outcome, ()) = tokio::join!(call.as_mut(), pause.resume_after_expiry());
    outcome
}

async fn assert_timeout(outcome: DbResponse) {
    match outcome {
        DbResponse::Error { fault } => {
            let (code, _) = crate::db_handler::db_fault_parts(&fault);
            // `timeout` = the cooperative in-statement deadline cut;
            // `tx_expired` would mean the pre-statement entry refusal.
            assert_eq!(code, "timeout");
        }
        other => panic!("expected cooperative in-statement timeout, got {other:?}"),
    }
}

async fn assert_removed(handler: &ShamirDbHandler, session: &Session, handle: u64) {
    assert!(matches!(
        handler.tx_registry.get_owned(handle, &session.session_id),
        Err(TxRegistryError::TxNotFound),
    ));
    match execute(handler, session, handle, read(BatchLimits::default())).await {
        DbResponse::Error { fault } => {
            assert_eq!(
                fault.code,
                shamir_query_types::wire::WireFaultCode::TxNotFound
            )
        }
        other => panic!("removed handle remained executable: {other:?}"),
    }
    assert!(handler.tx_registry.is_empty());
}

async fn repo_scope(
    db: &ShamirDb,
    repo: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let db = db.get_db("app").expect("db exists");
    let instance = db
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

// Existing server fixture convention: deep engine futures need a roomy stack.
fn on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(body())
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

/// Inferred red before this seam: the pre-lock rounded budget allows the read.
#[test]
fn tiny_remaining_lifetime_expires_while_waiting_for_context() {
    on_big_stack(|| async {
        let lifetime = Duration::from_nanos(123_456_789);
        let (handler, session, handle) = fixture(lifetime).await;
        let it = handler
            .tx_registry
            .get_owned(handle, &session.session_id)
            .expect("registered handle");
        let guard = it.ctx().lock().await;
        let mut call = Box::pin(execute(
            &handler,
            &session,
            handle,
            read(BatchLimits::default()),
        ));
        // One explicit poll proves execution reached the held context lock.
        poll_fn(|cx| {
            assert!(matches!(call.as_mut().poll(cx), Poll::Pending));
            Poll::Ready(())
        })
        .await;
        tokio::time::advance(lifetime).await;
        assert!(it.remaining_lifetime().is_zero());
        drop(guard);
        drop(it);
        match call.await {
            DbResponse::Error { fault } => {
                let (code, _) = crate::db_handler::db_fault_parts(&fault);
                assert_eq!(code, "timeout")
            }
            other => panic!("expected cooperative execution timeout, got {other:?}"),
        }
        assert_removed(&handler, &session, handle).await;
    });
}

/// The cooperative deadline cut covers by-condition UPDATEs DURING the
/// admitted statement: 200 rows exist BEFORE the snapshot opens, the admitted
/// conditional UPDATE would match all of them, and the budget expires while
/// the statement is parked INSIDE its scan.
///
/// Red-reason: expiring the clock BEFORE `tx_execute` only exercises the
/// pre-statement entry check (`tx_expired`). Here the write provably reached
/// the seam — which sits strictly after that entry check and before the
/// scan's first-chunk deadline check — so the `timeout` fault + removed
/// handle can only come from the cooperative cut inside the statement. The
/// deadline follows the tokio clock on BOTH sides (cap mint and check), so
/// the paused-clock advance moves it deterministically.
#[test]
fn expired_deadline_cuts_a_conditional_update_batch_and_removes_the_handle() {
    on_big_stack(|| async {
        const ROWS: i64 = 200;
        let lifetime = Duration::from_secs(300);
        let pause = StatementPause::new();
        let (handler, session, handle, resolver, scope) =
            seeded_fixture(lifetime, ROWS, Arc::clone(&pause)).await;

        let mut batch = Batch::new();
        batch.scopes([scope]);
        let filter = filter_lte(resolver.as_ref(), "id", ROWS - 1).expect("filter lowers");
        batch
            .try_update(
                "u",
                update("items")
                    .where_(filter)
                    .set(doc! { "v" => 0_i64 })
                    .scoped(resolver),
            )
            .expect("update registers");

        // Grab the tx BEFORE execute: after the cut the registry entry is
        // gone, so the clock assertion below needs the handle up front.
        let it = handler
            .tx_registry
            .get_owned(handle, &session.session_id)
            .expect("registered handle");
        let mut call = Box::pin(execute(&handler, &session, handle, batch.build()));
        drive_to_statement_seam_and_expire(&pause, lifetime, &mut call).await;
        // The deadline clock REALLY advanced: the tx's remaining lifetime
        // reads zero on the same paused tokio clock the deadline cap minted.
        assert!(
            it.remaining_lifetime().is_zero(),
            "the tx deadline clock never advanced"
        );
        drop(it);
        let outcome = resume_and_finish(&pause, &mut call).await;
        assert_timeout(outcome).await;
        assert_removed(&handler, &session, handle).await;
    });
}

/// The same seam for a by-condition DELETE: many pre-seeded rows, an admitted
/// conditional DELETE over all of them, the budget expiring while the
/// statement is parked INSIDE its scan. The batch is stopped before any op is
/// applied, the reply is the cooperative `timeout` (never `tx_expired`), and
/// the handle is removed.
#[test]
fn expired_deadline_cuts_a_conditional_delete_batch_and_removes_the_handle() {
    on_big_stack(|| async {
        const ROWS: i64 = 200;
        let lifetime = Duration::from_secs(300);
        let pause = StatementPause::new();
        let (handler, session, handle, resolver, scope) =
            seeded_fixture(lifetime, ROWS, Arc::clone(&pause)).await;

        let mut batch = Batch::new();
        batch.scopes([scope]);
        let filter = filter_lte(resolver.as_ref(), "id", ROWS - 1).expect("filter lowers");
        batch
            .try_delete("d", delete("items").where_(filter).scoped(resolver))
            .expect("delete registers");

        // Grab the tx BEFORE execute: after the cut the registry entry is
        // gone, so the clock assertion below needs the handle up front.
        let it = handler
            .tx_registry
            .get_owned(handle, &session.session_id)
            .expect("registered handle");
        let mut call = Box::pin(execute(&handler, &session, handle, batch.build()));
        drive_to_statement_seam_and_expire(&pause, lifetime, &mut call).await;
        // The deadline clock REALLY advanced: the tx's remaining lifetime
        // reads zero on the same paused tokio clock the deadline cap minted.
        assert!(
            it.remaining_lifetime().is_zero(),
            "the tx deadline clock never advanced"
        );
        drop(it);
        let outcome = resume_and_finish(&pause, &mut call).await;
        assert_timeout(outcome).await;
        assert_removed(&handler, &session, handle).await;
    });
}

/// Already correct on the base; red if the LimitExceeded removal arm is removed.
#[test]
fn work_limit_error_removes_handle() {
    on_big_stack(|| async {
        let (handler, session, handle) = fixture(Duration::from_secs(300)).await;
        let limits = BatchLimits {
            max_total_work: 0,
            ..BatchLimits::default()
        };
        match execute(&handler, &session, handle, read(limits)).await {
            DbResponse::Error { fault } => {
                let (code, _) = crate::db_handler::db_fault_parts(&fault);
                assert_eq!(code, "validation")
            }
            other => panic!("expected work-limit error, got {other:?}"),
        }
        assert_removed(&handler, &session, handle).await;
    });
}
