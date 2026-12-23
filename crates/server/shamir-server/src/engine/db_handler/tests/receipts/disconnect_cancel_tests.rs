//! Disconnect cancellation of owned mutation workers.
//!
//! Mutants these tests kill:
//! - `DisconnectCancel::disarm` removed, or the `Drop` firing regardless of
//!   the armed flag: an enrolled mutation refused during authorization (or a
//!   batch whose conditional mutations all skip) returns while the shared
//!   [`shamir_tx::CancelHandle`] is still `Running`; the armed drop wins the
//!   `Running → Cancelled` race against the waiter's `finish()` and the
//!   client receives the `cancelled` wire code instead of the real refusal
//!   (`enrolled_mutation_refused_during_authorization_answers_the_real_refusal`);
//! - the armed-drop cancellation removed (or `disarm` clearing eagerly at
//!   construction): a waiter dropped MID-EXECUTION would leave the detached
//!   worker uncancelled (`armed_guard_drop_cancels_the_running_handle`,
//!   `dropping_the_waiter_mid_execution_cancels_the_parked_worker`);
//! - `disarm` not reaching the shared handle (per-clone handle): the same
//!   refusal test fails because the waiter still loses the race;
//! - a write run on the request future when no export root is configured: the
//!   closed-tracker tests are served, and the dropped-request test loses the
//!   `CREATE TABLE` and lets shutdown pass it by;
//! - a claimed batch going on once its caller is gone or its session ended:
//!   the second table of those batches is created;
//! - the freeze queue bound applied without a freeze, no bound on the running
//!   writes, or the byte budget released with the dropped request.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::db_instance::logical_export::MaintenanceGate;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::create_table;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::{doc, Insert};
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_tx::{CancelHandle, CancelState};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::byte_budget::ByteBudget;
use crate::db_handler::DisconnectCancel;
use crate::db_handler::ShamirDbHandler;
use crate::subscriptions::flow::reactive::live_scope_fence;

/// Bounded wait floor: every wait in this file uses at least this bound and
/// completes through a HANDSHAKE (oneshot / `wait_cancelled`), never a sleep.
const BOUND: Duration = Duration::from_secs(120);
/// How long a wait that must not finish is watched.
const PARKED: Duration = Duration::from_millis(200);

/// An ARMED guard dropped on a `Running` handle must cancel it — this is the
/// disconnect path (waiter dropped mid-execution), not the normal path.
#[test]
fn armed_guard_drop_cancels_the_running_handle() {
    let cancel = Arc::new(CancelHandle::default());
    let guard = DisconnectCancel::new(Arc::clone(&cancel));
    assert_eq!(cancel.state(), CancelState::Running);
    drop(guard);
    assert_eq!(cancel.state(), CancelState::Cancelled);
}

/// A DISARMED guard (normal worker completion: the awaiting future resumed
/// from the join) drops without touching the handle — a batch refused during
/// authorization leaves the handle `Running`, and the drop must not win the
/// race against the waiter's `finish()`.
#[test]
fn disarmed_guard_drop_leaves_the_handle_running() {
    let cancel = Arc::new(CancelHandle::default());
    let guard = DisconnectCancel::new(Arc::clone(&cancel));
    guard.disarm();
    drop(guard);
    assert_eq!(cancel.state(), CancelState::Running);
}

/// Positive control for the wiring: the waiter future (the connection's
/// request task) is dropped MID-EXECUTION while its armed guard lives — the
/// shared handle must turn `Cancelled` through a handshake, not a sleep.
/// Runtime flavour: tokio multi-thread (two workers), so the aborted waiter
/// and the observing `wait_cancelled` progress on independent threads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_waiter_mid_execution_cancels_the_parked_worker() {
    let cancel = Arc::new(CancelHandle::default());
    let (guard_up_tx, guard_up_rx) = oneshot::channel::<()>();
    let waiter = tokio::spawn({
        let cancel = Arc::clone(&cancel);
        async move {
            let guard = DisconnectCancel::new(cancel);
            // Handshake: the armed guard now lives inside this waiter future.
            let _ = guard_up_tx.send(());
            // Park "mid-execution"; only the abort below ends this future.
            std::future::pending::<()>().await;
            drop(guard); // unreachable; keeps the guard alive to the drop
        }
    });
    tokio::time::timeout(BOUND, guard_up_rx)
        .await
        .expect("waiter guard handshake bounded")
        .expect("waiter guard handshake");
    // Drop the waiter MID-EXECUTION (this is the disconnect).
    waiter.abort();
    // Completion handshake: the armed drop cancelled the shared handle.
    tokio::time::timeout(BOUND, cancel.wait_cancelled())
        .await
        .expect("the dropped waiter must cancel the shared handle (bounded)");
}

/// THE defect: an enrolled mutation (write leaf ⇒ maintenance-enrolled ⇒
/// owned worker) refused during authorization used to answer the `cancelled`
/// wire code, because the guard dropped after the join fired
/// `Running → Cancelled` before the waiter's `finish()`. With the disarm at
/// the completion boundary the REAL refusal reaches the client.
/// Runtime flavour: current-thread — the whole path is one task awaiting the
/// owned worker; no concurrent waiter is needed.
#[tokio::test]
async fn enrolled_mutation_refused_during_authorization_answers_the_real_refusal() {
    let db = ShamirDb::init_memory().await.expect("memory db");
    // The database is owned by ANOTHER actor: the session's actor is refused
    // during `authorize_batch`, before planning or execution.
    let owner = Actor::User(principal64([0x11; 16]));
    db.create_db_as("app", owner.clone())
        .await
        .expect("create the foreign-owned database");
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
        owner,
    )
    .await
    .expect("create the foreign-owned repository");
    let session = Arc::new(Session::new(
        [0x22; 16],
        "intruder".into(),
        SessionPermissions::new(false, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    ));
    // Declared scope: without it the dictionary preflight refuses first.
    let scope = live_scope_fence(&db, "app", "main")
        .await
        .expect("live dictionary scope");
    // Enrolled: the shared maintenance gate routes the write batch through
    // the owned worker with the disconnect guard armed around the join.
    let handler = Arc::new(
        ShamirDbHandler::new(Arc::new(db)).with_maintenance_gate(MaintenanceGate::default()),
    );
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch
        .try_insert(
            "written",
            Insert::with_repo("main", "items").row(doc().set("n", 1).unwrap()),
            &seed_dict(),
        )
        .expect("insert registers");
    let request = DbRequest::Execute {
        query_version: 5,
        db: "app".into(),
        batch: batch.build(),
    };
    let bytes = wire_encode(&request).unwrap();
    let wire = tokio::time::timeout(BOUND, async {
        let conn = ConnectionServices::without_push(0);
        handler.handle(&session, &bytes, &conn).await.unwrap()
    })
    .await
    .expect("the refused batch must return while the worker finishes (bounded)");
    let response: DbResponse = wire_decode(&wire).unwrap();
    let DbResponse::Error { fault } = response else {
        panic!("an unauthorized write must be refused, got: {response:?}");
    };
    let (code, message) = crate::db_handler::db_fault_parts(&fault);
    // Mutant: an armed drop after the join answers the cancelled code.
    assert_ne!(
        code,
        shamir_query_types::wire::error_code::CANCELLED,
        "the real authorization refusal must survive the guard drop: {code} {message}"
    );
    // The typed authorization refusal: `Authorized::authorize` maps every
    // denial to `query_coded("", "access_denied", <AccessError display>)`
    // (authorized.rs); the wire message is the `BatchError` display
    // "Query '' failed [access_denied]: " followed by the `AccessError`
    // display "access denied: <actor> cannot <action> on <path>".
    assert_eq!(
        code, "access_denied",
        "the unauthorized write must answer the typed authorization refusal: {code} {message}"
    );
}

/// A handler with no export root over `app/main/items`, and its superuser.
async fn gateless_fixture() -> (Arc<ShamirDb>, Arc<ShamirDbHandler>, Arc<Session>) {
    let db = ShamirDb::init_memory().await.expect("memory db");
    db.create_db_as("app", Actor::System)
        .await
        .expect("create the database");
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
        Actor::System,
    )
    .await
    .expect("create the repository");
    let db = Arc::new(db);
    let handler = Arc::new(ShamirDbHandler::new(Arc::clone(&db)));
    let session = Arc::new(Session::new(
        [0x33; 16],
        "root".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    ));
    (db, handler, session)
}

async fn send(handler: &ShamirDbHandler, session: &Session, request: DbRequest) -> DbResponse {
    let bytes = wire_encode(&request).unwrap();
    let conn = ConnectionServices::without_push(0);
    let wire = tokio::time::timeout(BOUND, handler.handle(session, &bytes, &conn))
        .await
        .expect("request bounded")
        .expect("dispatch");
    wire_decode(&wire).unwrap()
}

fn execute(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: 5,
        db: "app".into(),
        batch,
    }
}

fn refusal_code(response: DbResponse) -> String {
    let DbResponse::Error { fault } = response else {
        panic!("expected a refusal, got {response:?}");
    };
    crate::db_handler::db_fault_parts(&fault).0
}

/// A request has claimed its commit: it can no longer be cancelled.
fn commit_claimed(handler: &ShamirDbHandler) -> bool {
    let mut claimed = false;
    handler
        .activity_requests
        .for_each(|entry| claimed |= entry.cancel.state() == CancelState::Committing);
    claimed
}

/// Once shutdown stops admitting workers a write is refused: it does not run on
/// the request future, which shutdown aborts. A read still does.
#[tokio::test]
async fn a_write_without_an_export_root_needs_a_worker_shutdown_waits_for() {
    let (db, handler, session) = gateless_fixture().await;
    handler.owned_mutation_tasks().close();

    let mut create = Batch::new();
    create.create_table("make", create_table("late").repo("main"));
    let response = send(&handler, &session, execute(create.build())).await;
    assert_eq!(refusal_code(response), "server_busy");
    assert!(!db.get_db("app").unwrap().has_table("main", "late"));

    let scope = live_scope_fence(&db, "app", "main")
        .await
        .expect("live dictionary scope");
    let mut read = Batch::new();
    read.scopes([scope]);
    read.try_query("r", Query::from("items"))
        .expect("query registers");
    let response = send(&handler, &session, execute(read.build())).await;
    assert!(matches!(response, DbResponse::Batch { .. }), "{response:?}");
}

#[tokio::test]
async fn an_interactive_write_without_an_export_root_needs_a_worker_too() {
    let (db, handler, session) = gateless_fixture().await;
    let begin = DbRequest::TxBegin {
        query_version: 5,
        db: "app".into(),
        repo: "main".into(),
        isolation: None,
    };
    let opened = send(&handler, &session, begin).await;
    let DbResponse::TxOpened { tx_handle, .. } = opened else {
        panic!("begin failed: {opened:?}");
    };
    handler.owned_mutation_tasks().close();

    let scope = live_scope_fence(&db, "app", "main")
        .await
        .expect("live dictionary scope");
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch
        .try_insert(
            "written",
            Insert::with_repo("main", "items").row(doc().set("n", 1).unwrap()),
            &seed_dict(),
        )
        .expect("insert registers");
    let request = DbRequest::TxExecute {
        query_version: 5,
        db: "app".into(),
        tx_handle,
        batch: batch.build(),
    };
    let response = send(&handler, &session, request).await;
    assert_eq!(refusal_code(response), "server_busy");
}

/// The request task is aborted on shutdown and on disconnect: a write that
/// claimed its commit still finishes, and shutdown waits for it.
#[tokio::test]
async fn a_dropped_request_leaves_its_write_to_finish_on_the_worker() {
    let (db, handler, session) = gateless_fixture().await;
    // `CREATE TABLE` claims its commit and then parks here.
    let control = db.lock_replication_control().await;
    let mut create = Batch::new();
    create.create_table("make", create_table("slow").repo("main"));
    let request = execute(create.build());
    let waiter = tokio::spawn({
        let handler = Arc::clone(&handler);
        let session = Arc::clone(&session);
        async move { send(&handler, &session, request).await }
    });
    tokio::time::timeout(BOUND, async {
        while !commit_claimed(&handler) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the write reaches its commit claim");

    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());

    let tasks = handler.owned_mutation_tasks();
    tasks.close();
    assert!(
        tokio::time::timeout(PARKED, tasks.wait()).await.is_err(),
        "shutdown must wait for the write"
    );
    drop(control);
    tokio::time::timeout(BOUND, tasks.wait())
        .await
        .expect("the worker finishes");
    assert!(db.get_db("app").unwrap().has_table("main", "slow"));
}

/// Two tables, the second only after the first.
fn two_tables() -> BatchRequest {
    let mut batch = Batch::new();
    let first = batch.create_table("first", create_table("first").repo("main"));
    batch.op_after("second", create_table("second").repo("main"), &[&first]);
    batch.build()
}

fn root() -> Session {
    Session::new(
        [0x33; 16],
        "root".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

fn spawn_send(
    handler: &Arc<ShamirDbHandler>,
    session: &Arc<Session>,
    request: DbRequest,
) -> JoinHandle<DbResponse> {
    let handler = Arc::clone(handler);
    let session = Arc::clone(session);
    tokio::spawn(async move { send(&handler, &session, request).await })
}

/// Until `writes` batches claimed their commit, or one of `waiters` answered.
async fn parked(handler: &ShamirDbHandler, waiters: &[JoinHandle<DbResponse>], writes: usize) {
    tokio::time::timeout(BOUND, async {
        loop {
            let mut claimed = 0;
            handler.activity_requests.for_each(|entry| {
                claimed += usize::from(entry.cancel.state() == CancelState::Committing);
            });
            if claimed >= writes || waiters.iter().any(JoinHandle::is_finished) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the writes reach their commit claim");
}

async fn finish_workers(handler: &ShamirDbHandler) {
    let tasks = handler.owned_mutation_tasks();
    tasks.close();
    tokio::time::timeout(BOUND, tasks.wait())
        .await
        .expect("the workers finish");
}

fn has_table(db: &ShamirDb, table: &str) -> bool {
    db.get_db("app").unwrap().has_table("main", table)
}

/// A claimed batch whose request is dropped finishes the operation under way
/// and starts no other.
#[tokio::test]
async fn a_dropped_request_starts_no_further_operation() {
    let (db, handler, session) = gateless_fixture().await;
    let control = db.lock_replication_control().await;
    let waiters = [spawn_send(&handler, &session, execute(two_tables()))];
    parked(&handler, &waiters, 1).await;

    let [waiter] = waiters;
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    drop(control);
    finish_workers(&handler).await;

    assert!(has_table(&db, "first"));
    assert!(!has_table(&db, "second"));
}

/// A fixture whose session is in the server's store.
async fn stored_session_fixture() -> (
    Arc<ShamirDb>,
    Arc<ShamirDbHandler>,
    Arc<SessionStore>,
    Arc<Session>,
) {
    let (db, _, _) = gateless_fixture().await;
    let store = Arc::new(SessionStore::new());
    let session = store.insert([9; 32], root());
    let handler = ShamirDbHandler::new(Arc::clone(&db)).with_session_store(Arc::clone(&store));
    (db, Arc::new(handler), store, session)
}

/// A logout or kick stops a claimed batch between operations.
#[tokio::test]
async fn an_ended_session_stops_its_batch_between_operations() {
    let (db, handler, store, session) = stored_session_fixture().await;
    let control = db.lock_replication_control().await;
    let waiters = [spawn_send(&handler, &session, execute(two_tables()))];
    parked(&handler, &waiters, 1).await;

    store.remove(&session.session_id);
    drop(control);
    let [waiter] = waiters;
    let response = tokio::time::timeout(BOUND, waiter)
        .await
        .expect("answered")
        .expect("joined");

    assert!(matches!(response, DbResponse::Error { .. }), "{response:?}");
    assert!(has_table(&db, "first"), "what was applied stays");
    assert!(!has_table(&db, "second"));
}

#[tokio::test]
async fn an_ended_session_stops_its_interactive_batch_too() {
    let (db, handler, store, session) = stored_session_fixture().await;
    let begin = DbRequest::TxBegin {
        query_version: 5,
        db: "app".into(),
        repo: "main".into(),
        isolation: None,
    };
    let opened = send(&handler, &session, begin).await;
    let DbResponse::TxOpened { tx_handle, .. } = opened else {
        panic!("begin failed: {opened:?}");
    };
    let control = db.lock_replication_control().await;
    let request = DbRequest::TxExecute {
        query_version: 5,
        db: "app".into(),
        tx_handle,
        batch: two_tables(),
    };
    let waiters = [spawn_send(&handler, &session, request)];
    parked(&handler, &waiters, 1).await;

    store.remove(&session.session_id);
    drop(control);
    let [waiter] = waiters;
    let response = tokio::time::timeout(BOUND, waiter)
        .await
        .expect("answered")
        .expect("joined");

    assert!(matches!(response, DbResponse::Error { .. }), "{response:?}");
    assert!(has_table(&db, "first"));
    assert!(!has_table(&db, "second"));
}

/// The queue bound is for writes held back by a freeze; an export root alone
/// limits nothing.
#[tokio::test]
async fn an_export_root_refuses_no_write_without_a_freeze() {
    const WRITES: usize = 40;
    let (db, _, session) = gateless_fixture().await;
    let handler = Arc::new(
        ShamirDbHandler::new(Arc::clone(&db)).with_maintenance_gate(MaintenanceGate::default()),
    );
    let control = db.lock_replication_control().await;
    let waiters: Vec<_> = (0..WRITES)
        .map(|i| {
            let mut batch = Batch::new();
            batch.create_table("make", create_table(format!("t{i}")).repo("main"));
            spawn_send(&handler, &session, execute(batch.build()))
        })
        .collect();
    parked(&handler, &waiters, WRITES).await;
    drop(control);

    for waiter in waiters {
        let response = tokio::time::timeout(BOUND, waiter)
            .await
            .expect("answered")
            .expect("joined");
        assert!(matches!(response, DbResponse::Batch { .. }), "{response:?}");
    }
}

#[tokio::test]
async fn running_writes_are_bounded_without_an_export_root() {
    let (db, _, session) = gateless_fixture().await;
    let handler = Arc::new(ShamirDbHandler::new(Arc::clone(&db)).with_running_write_slots(1));
    let control = db.lock_replication_control().await;
    let waiters = [spawn_send(&handler, &session, execute(two_tables()))];
    parked(&handler, &waiters, 1).await;

    let mut batch = Batch::new();
    batch.create_table("make", create_table("late").repo("main"));
    let response = send(&handler, &session, execute(batch.build())).await;

    assert_eq!(refusal_code(response), "server_busy");
    drop(control);
    finish_workers(&handler).await;
    assert!(!has_table(&db, "late"));
}

/// The reply is still being built after the request is dropped: its bytes stay
/// reserved until the worker is done.
#[tokio::test]
async fn the_byte_budget_stays_with_a_running_write() {
    let (db, _, session) = gateless_fixture().await;
    let budget = ByteBudget::new(Some(256 * 1024 * 1024));
    let handler = Arc::new(ShamirDbHandler::new(Arc::clone(&db)).with_byte_budget(budget.clone()));
    let control = db.lock_replication_control().await;
    let waiters = [spawn_send(&handler, &session, execute(two_tables()))];
    parked(&handler, &waiters, 1).await;

    let [waiter] = waiters;
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    assert!(budget.used() > 0, "the worker is still charged");

    drop(control);
    finish_workers(&handler).await;
    assert_eq!(budget.used(), 0);
}

fn seed_dict() -> LocalFieldDictionary {
    let mut dict = LocalFieldDictionary::new();
    for (i, field) in ["id", "v", "name", "_id", "n", "payload", "note", "tag"]
        .iter()
        .enumerate()
    {
        dict.touch(field, FieldId::new(i as u64 + 1).expect("nonzero field id"))
            .expect("dictionary touch");
    }
    dict
}
