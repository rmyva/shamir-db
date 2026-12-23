//! Commit cleanup regressions exercise real pessimistic locks and wire commits.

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
use shamir_query_builder::batch::{Batch, Isolation};
use shamir_query_builder::{doc, filter, write};
use shamir_query_types::batch::IsolationLevel;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_sync::durability::tx_cancel::TxParkedState;
use shamir_test_diag::FlakeGuard;
use shamir_tx::{LockMode, MvccStore, RepoTxGate, TxContext};
use shamir_types::access::{ResourceMeta, ResourcePath};
use tokio::sync::{oneshot, Notify};
use tokio_util::task::AbortOnDropHandle;

use crate::db_handler::declare_live_scopes;
use crate::db_handler::handler::ShamirDbHandler;
use crate::tx_registry::{InteractiveTx, TxAbortRelease};
use crate::version::CURRENT_QUERY_LANG_VERSION;

const TIMEOUT: Duration = Duration::from_secs(120);
const DB: &str = "app";
const REPO: &str = "main";
const TABLE: &str = "items";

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
    db.create_db_as(DB, owner.clone()).await.unwrap();
    db.add_repo_as(
        DB,
        RepoConfig::new(REPO, BoxRepoFactory::in_memory()).add_table(TableConfig::new(TABLE)),
        owner.clone(),
    )
    .await
    .unwrap();
    let db = Arc::new(db);
    let handler = ShamirDbHandler::new(Arc::clone(&db));
    (db, handler, owner)
}

/// Live dictionary resolver (`items.n`) and scope fence for the fixture
/// repo, built the public write-admission way.
pub(super) async fn repo_scope(
    db: &ShamirDb,
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    use shamir_query_builder::dict::LocalFieldDictionary;
    use shamir_query_types::read::FieldId;
    let database = db.get_db(DB).expect("db exists");
    let repo = database.get_repo(REPO).expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    let key = interner
        .touch_ind("n")
        .expect("interner touch n")
        .into_key();
    let id = FieldId::new(key.id()).expect("nonzero field id");
    dict.touch("n", id).expect("dictionary touch failed");
    let scope = shamir_query_types::read::ScopeTable {
        repo: REPO.to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (std::rc::Rc::new(dict), scope)
}

async fn wire(handler: &ShamirDbHandler, who: &Session, request: DbRequest) -> DbResponse {
    let bytes = wire_encode(&request).unwrap();
    let reply = handler
        .handle(who, &bytes, &ConnectionServices::without_push(0))
        .await
        .unwrap();
    wire_decode(&reply).unwrap()
}

fn execute(batch: shamir_query_builder::BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: DB.into(),
        batch,
    }
}
/// A read request declaring the live dictionaries, as clients send it.
async fn declared_read(db: &ShamirDb, batch: &Batch) -> DbRequest {
    let mut request = batch.build();
    declare_live_scopes(db, DB, &mut request).await;
    execute(request)
}
fn commit_request(id: u64) -> DbRequest {
    DbRequest::TxCommit {
        query_version: CURRENT_QUERY_LANG_VERSION,
        visibility_wait: None,
        db: DB.into(),
        tx_handle: id,
    }
}
fn begin_request() -> DbRequest {
    DbRequest::TxBegin {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: DB.into(),
        repo: REPO.into(),
        isolation: Some(IsolationLevel::Pessimistic),
    }
}
fn update_where(
    scope: &std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    where_n: i64,
    set_n: i64,
) -> shamir_query_types::write::UpdateOp {
    write::Update::with_repo(REPO, TABLE)
        .where_(filter::eq(scope.as_ref(), "n", where_n).expect("filter"))
        .set(doc! { "n" => set_n })
        .scoped(scope.clone())
        .build()
        .unwrap()
}
fn stage_update(
    scope: &(
        std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
        shamir_query_types::read::ScopeTable,
    ),
    id: u64,
    where_n: i64,
    set_n: i64,
) -> DbRequest {
    let mut batch = Batch::new();
    batch.scopes([scope.1.clone()]);
    batch.update("staged", update_where(&scope.0, where_n, set_n));
    DbRequest::TxExecute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: DB.into(),
        tx_handle: id,
        batch: batch.build(),
    }
}
fn blocked_update(
    scope: &(
        std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
        shamir_query_types::read::ScopeTable,
    ),
    n: i64,
) -> DbRequest {
    let mut batch = Batch::new();
    batch.transactional().isolation(Isolation::Pessimistic);
    batch.scopes([scope.1.clone()]);
    batch.update("blocked", update_where(&scope.0, n, -n));
    execute(batch.build())
}
async fn storage(handler: &ShamirDbHandler) -> (Arc<RepoTxGate>, Arc<MvccStore>) {
    let db = handler.db().get_db(DB).unwrap();
    let table = db.get_table(REPO, TABLE).await.unwrap();
    let gate = db.get_repo(REPO).unwrap().tx_gate().await.unwrap();
    (gate, table.mvcc_store_for_test().unwrap())
}
async fn seed_row(handler: &ShamirDbHandler, admin: &Session, n: i64) -> RecordKey {
    let scope = repo_scope(handler.db()).await;
    let mut batch = Batch::new();
    batch.scopes([scope.1.clone()]);
    let handle = batch
        .try_insert(
            "i",
            write::insert(TABLE).rows([doc! { "n" => n }]),
            scope.0.as_ref(),
        )
        .expect("insert builder");
    let DbResponse::Batch { response } = wire(handler, admin, execute(batch.build())).await else {
        panic!("seed insert failed")
    };
    let id: shamir_types::types::record_id::RecordId = match response.results
        [&shamir_query_types::read::OpSlot(handle.slot())]
        .records
        .first()
    {
        // Numeric DML rows arrive as tag-22 map rows carrying the id.
        Some(QueryRecord::Full(_, Some(id))) => *id,
        Some(QueryRecord::Inserted(record)) => record.id.expect("inserted id"),
        other => panic!("seed insert row: {other:?}"),
    };
    RecordKey::from_slice(id.as_bytes())
}
async fn begin_locked_wire(
    handler: &ShamirDbHandler,
    owner: &Session,
    scope: &(
        std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
        shamir_query_types::read::ScopeTable,
    ),
    n: i64,
) -> u64 {
    let id = match wire(handler, owner, begin_request()).await {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        x => panic!("begin: {x:?}"),
    };
    assert!(matches!(
        wire(handler, owner, stage_update(scope, id, n, n + 100)).await,
        DbResponse::TxBatch { .. }
    ));
    id
}
fn spawn_waiter(
    handler: &Arc<ShamirDbHandler>,
    waiter: Session,
    scope: &(
        std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
        shamir_query_types::read::ScopeTable,
    ),
    n: i64,
) -> AbortOnDropHandle<DbResponse> {
    let handler = Arc::clone(handler);
    let request = blocked_update(scope, n);
    AbortOnDropHandle::new(tokio::spawn(async move {
        wire(&handler, &waiter, request).await
    }))
}
async fn expect_waiter_proceeds(pending: AbortOnDropHandle<DbResponse>) {
    let response = tokio::time::timeout(TIMEOUT, pending)
        .await
        .unwrap()
        .unwrap();
    let DbResponse::Batch { response } = response else {
        panic!("waiter response: {response:?}")
    };
    assert!(response.results.contains_key(&OpSlot(0)));
}
async fn wait_for_lock_release(mvcc: &MvccStore, baseline: usize) {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            if mvcc.locks_len() == baseline {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

// The fixture's lock is registered in TxContext with the exact table token/key,
// so the production release routine removes the real MVCC lock.
async fn manual_locked(
    db: &ShamirDb,
    handler: &ShamirDbHandler,
    owner_actor: &Actor,
    who: &Session,
    key: RecordKey,
    release: TxAbortRelease,
) -> u64 {
    let repo = db.get_db(DB).unwrap().get_repo(REPO).unwrap();
    let table = db.get_table(DB, REPO, TABLE).await.unwrap();
    let token = table.table_token();
    let mvcc = table.mvcc_store_for_test().unwrap();
    let (ctx, snapshot, _) = db
        .tx_begin_as(owner_actor.clone(), DB, REPO, "pessimistic")
        .await
        .unwrap();
    ctx.record_locked_key(token, key.clone());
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
    handler
        .tx_registry()
        .register_activity(
            id,
            InteractiveTx::new(
                ctx,
                snapshot,
                who.session_id,
                who.user_id,
                DB.into(),
                REPO.into(),
                Duration::from_secs(3_600),
                release,
            )
            .with_bound_repo(repo),
            who.activity_handle(),
            Arc::from(who.username.as_str()),
        )
        .unwrap();
    id
}
fn release_real(db: &ShamirDb, count: Arc<AtomicUsize>) -> TxAbortRelease {
    let bound = db.get_db(DB).unwrap().get_repo(REPO).unwrap();
    Arc::new(move |ctx| {
        let count = Arc::clone(&count);
        let core = bound.core().clone();
        Box::pin(async move {
            count.fetch_add(1, Ordering::SeqCst);
            release_interactive_tx_locks(&ctx, &core).await;
        })
    })
}
fn parked_release_waiter(
    db: &ShamirDb,
    count: Arc<AtomicUsize>,
) -> (
    TxAbortRelease,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
    oneshot::Receiver<()>,
) {
    let (started_tx, started_rx) = oneshot::channel();
    let (gate_tx, gate_rx) = oneshot::channel();
    let (finished_tx, finished_rx) = oneshot::channel();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let gate_rx = Arc::new(Mutex::new(Some(gate_rx)));
    let finished_tx = Arc::new(Mutex::new(Some(finished_tx)));
    let bound = db.get_db(DB).unwrap().get_repo(REPO).unwrap();
    let release: TxAbortRelease = Arc::new(move |ctx: TxContext| {
        let started = started_tx.lock().unwrap().take().unwrap();
        let gate = gate_rx.lock().unwrap().take().unwrap();
        let finished = finished_tx.lock().unwrap().take().unwrap();
        let count = Arc::clone(&count);
        let core = bound.core().clone();
        Box::pin(async move {
            let _ = started.send(());
            let _ = gate.await;
            count.fetch_add(1, Ordering::SeqCst);
            release_interactive_tx_locks(&ctx, &core).await;
            let _ = finished.send(());
        })
    });
    (release, started_rx, gate_tx, finished_rx)
}
async fn wait<T>(rx: oneshot::Receiver<T>, why: &str) -> T {
    tokio::time::timeout(TIMEOUT, rx)
        .await
        .unwrap_or_else(|_| panic!("{why} timeout"))
        .unwrap_or_else(|_| panic!("{why} sender dropped"))
}

/// Denial must await one release before reply on Tokio's default current-thread runtime. Kills denial-leaves-locks, reply-before-release, and double-release.
#[tokio::test]
async fn denied_commit_releases_exactly_once() {
    let guard = FlakeGuard::with_watchdog("denied_commit_releases_exactly_once", TIMEOUT);
    tokio::time::timeout(TIMEOUT, async {
        let (db, handler, actor) = fixture().await;
        let owner = session(1, 1, false);
        let admin = session(9, 9, true);
        let key = seed_row(&handler, &admin, 1).await;
        let (_, mvcc) = storage(&handler).await;
        let base = mvcc.locks_len();
        let count = Arc::new(AtomicUsize::new(0));
        let id = manual_locked(
            &db,
            &handler,
            &actor,
            &owner,
            key,
            release_real(&db, count.clone()),
        )
        .await;
        db.set_resource_meta(
            &ResourcePath::database(DB),
            &ResourceMeta::owned_enforced(Actor::System),
        )
        .await
        .expect("narrow ACL");
        let DbResponse::Error { fault } = wire(&handler, &owner, commit_request(id)).await else {
            panic!("expected denial")
        };
        let (code, _message) = crate::db_handler::db_fault_parts(&fault);
        assert_eq!(code, "access_denied");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(matches!(
            handler.tx_registry().peek(id),
            TxParkedState::Gone
        ));
        let scope = repo_scope(db.as_ref()).await;
        let next = begin_locked_wire(&handler, &session(2, 2, true), &scope, 1).await;
        assert!(matches!(
            wire(
                &handler,
                &session(2, 2, true),
                DbRequest::TxRollback {
                    db: DB.into(),
                    tx_handle: next
                }
            )
            .await,
            DbResponse::TxRolledBack { .. }
        ));
        wait_for_lock_release(&mvcc, base).await;
    })
    .await
    .expect("scenario timeout");
    guard.mark("single awaited release");
}

/// Detached release survives cancellation; current-thread runtime. Kills cancelled-inline-release.
#[tokio::test]
async fn drop_during_denial_release_still_releases() {
    let guard = FlakeGuard::with_watchdog("drop_during_denial_release_still_releases", TIMEOUT);
    tokio::time::timeout(TIMEOUT, async {
        let (db, handler, actor) = fixture().await;
        let owner = session(1, 1, false);
        let key = seed_row(&handler, &session(9, 9, true), 1).await;
        let (_, mvcc) = storage(&handler).await;
        let base = mvcc.locks_len();
        let count = Arc::new(AtomicUsize::new(0));
        let (release, started, gate, finished) = parked_release_waiter(&db, count.clone());
        let id = manual_locked(&db, &handler, &actor, &owner, key, release).await;
        db.set_resource_meta(
            &ResourcePath::database(DB),
            &ResourceMeta::owned_enforced(Actor::System),
        )
        .await
        .unwrap();
        let h = handler.clone();
        let who = session(1, 1, false);
        let task = tokio::spawn(async move { wire(&h, &who, commit_request(id)).await });
        wait(started, "release started").await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        gate.send(()).unwrap();
        wait(finished, "release finished").await;
        let scope = repo_scope(db.as_ref()).await;
        let next = begin_locked_wire(&handler, &session(9, 9, true), &scope, 1).await;
        assert!(matches!(
            wire(
                &handler,
                &session(9, 9, true),
                DbRequest::TxRollback {
                    db: DB.into(),
                    tx_handle: next
                }
            )
            .await,
            DbResponse::TxRolledBack { .. }
        ));
        wait_for_lock_release(&mvcc, base).await;
    })
    .await
    .expect("scenario timeout");
    guard.mark("release survived abort");
}

/// Cancellation after commit handoff retains cleanup ownership; current-thread runtime. Kills no-cleanup-owner.
#[tokio::test]
async fn drop_before_the_pipeline_releases() {
    let guard = FlakeGuard::with_watchdog("drop_before_the_pipeline_releases", TIMEOUT);
    tokio::time::timeout(TIMEOUT, async {
        let (db, base, actor) = fixture().await; let owner = session(1, 1, true); let key = seed_row(&base, &session(9, 9, true), 1).await;
        let (_, mvcc) = storage(&base).await; let baseline = mvcc.locks_len(); let count = Arc::new(AtomicUsize::new(0)); let (release, started, gate, finished) = parked_release_waiter(&db, count.clone());
        let id = manual_locked(&db, &base, &actor, &owner, key, release).await; let reached = Arc::new(tokio::sync::Barrier::new(2)); let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = base.clone().with_commit_handoff_pause(id, reached.clone(), resume);
        let h = handler.clone(); let who = session(1, 1, true); let task = tokio::spawn(async move { wire(&h, &who, commit_request(id)).await });
        tokio::time::timeout(TIMEOUT, reached.wait()).await.unwrap(); task.abort(); assert!(task.await.unwrap_err().is_cancelled()); wait(started, "cleanup release started").await; gate.send(()).unwrap(); wait(finished, "cleanup release finished").await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let scope = repo_scope(db.as_ref()).await;
        let next = begin_locked_wire(&handler, &session(2, 2, true), &scope, 1).await;
        assert!(matches!(wire(&handler, &session(2, 2, true), DbRequest::TxRollback { db: DB.into(), tx_handle: next }).await, DbResponse::TxRolledBack { .. }));
        wait_for_lock_release(&mvcc, baseline).await;
        assert!(matches!(wire(&handler, &owner, DbRequest::TxExecute { query_version: CURRENT_QUERY_LANG_VERSION, db: DB.into(), tx_handle: id, batch: Batch::new().build() }).await, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::TxNotFound));
    }).await.expect("scenario timeout");
    guard.mark("cleanup owned release");
}

/// Catches rollback failing to release the exclusive MVCC lock: the writer remains waiting or its
/// `n=-1` write never lands. The old `yield_now/is_finished` probe was insufficient; wait for the
/// second tx's LockState::Lock activity to prove it is parked on the held key before rollback.
#[tokio::test]
async fn pessimistic_writer_proceeds_after_owner_rollback() {
    let guard =
        FlakeGuard::with_watchdog("pessimistic_writer_proceeds_after_owner_rollback", TIMEOUT);
    tokio::time::timeout(TIMEOUT, async {
        let (db, handler, actor) = fixture().await;
        let owner = session(1, 1, true);
        let key = seed_row(&handler, &session(9, 9, true), 1).await;
        let (_, mvcc) = storage(&handler).await;
        let baseline = mvcc.locks_len();
        let id = manual_locked(
            &db,
            &handler,
            &actor,
            &owner,
            key,
            release_real(&db, Arc::new(AtomicUsize::new(0))),
        )
        .await;
        let scope = repo_scope(db.as_ref()).await;
        let pending = spawn_waiter(&Arc::new(handler.clone()), session(2, 2, true), &scope, 1);
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let mut waiting = false;
                handler.activity_requests.for_each(|entry| {
                    if entry.cancel.waiting() == shamir_tx::WaitState::Lock {
                        waiting = true;
                    }
                });
                if waiting {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("second writer never registered while waiting for the lock");
        assert!(matches!(
            wire(
                &handler,
                &owner,
                DbRequest::TxRollback {
                    db: DB.into(),
                    tx_handle: id
                }
            )
            .await,
            DbResponse::TxRolledBack { .. }
        ));
        expect_waiter_proceeds(pending).await;
        let mut batch = Batch::new();
        batch.query(
            "read",
            shamir_query_builder::Query::from(TABLE)
                .build()
                .expect("read query"),
        );
        let request = declared_read(db.as_ref(), &batch).await;
        let rows = wire(&handler, &session(9, 9, true), request).await;
        let DbResponse::Batch { response } = rows else {
            panic!("read after second writer: {rows:?}")
        };
        // Numeric rows arrive as ID-keyed `Full` map bodies; the name-keyed
        // accessor only sees `Direct`/`Inserted` rows and returns `None`.
        let field_n = repo_scope(db.as_ref())
            .await
            .0
            .field("n")
            .expect("n interned");
        let row = &response.results[&shamir_query_types::read::OpSlot(0)].records[0];
        let got = match row {
            QueryRecord::Full(shamir_query_types::write::DVal::Map(map), _) => {
                match map.get(&field_n) {
                    Some(shamir_query_types::write::DVal::Int(value)) => Some(*value),
                    _ => None,
                }
            }
            _ => None,
        };
        assert_eq!(got, Some(-1));
        wait_for_lock_release(&mvcc, baseline).await;
    })
    .await
    .expect("pessimistic writer scenario timed out");
    guard.mark("blocked writer succeeded after rollback");
}

#[tokio::test]
async fn successful_commit_never_calls_the_releaser() {
    let guard = FlakeGuard::with_watchdog("successful_commit_never_calls_the_releaser", TIMEOUT);
    tokio::time::timeout(TIMEOUT, async {
        let (db, handler, actor) = fixture().await; let owner = session(1, 1, true); let key = seed_row(&handler, &session(9, 9, true), 1).await;
        let (_, mvcc) = storage(&handler).await; let baseline = mvcc.locks_len(); let count = Arc::new(AtomicUsize::new(0));
        let scope = repo_scope(db.as_ref()).await;
        let id = manual_locked(&db, &handler, &actor, &owner, key, release_real(&db, count.clone())).await;
        assert!(matches!(wire(&handler, &owner, commit_request(id)).await, DbResponse::TxCommitted { ref transaction } if transaction.is_committed()));
        assert!(matches!(wire(&handler, &session(2, 2, true), blocked_update(&scope, 1)).await, DbResponse::Batch { .. }));
        wait_for_lock_release(&mvcc, baseline).await; assert_eq!(count.load(Ordering::SeqCst), 0);
    }).await.expect("scenario timeout");
    guard.mark("successful commit avoided cleanup releaser");
}

/// The pre-fix handler cached the old gate before the facade call; the facade opened the old
/// repository before this moved pause, then rename+recreate made the post-name lookup see the
/// replacement. Its old pre/post ptr_eq therefore returned server_busy instead of TxOpened.
/// The facade's returned RepoInstance must be parked: binding the replacement after open would
/// fail the gate identity assertions below.
#[tokio::test]
async fn begin_binds_the_repository_it_opened_on() {
    let guard = FlakeGuard::with_watchdog("begin_binds_the_repository_it_opened_on", TIMEOUT);
    tokio::time::timeout(TIMEOUT, async {
        let (db, handler, owner_actor) = fixture().await;
        let owner = session(1, 1, true);
        let original_repo = db.get_db(DB).unwrap().get_repo(REPO).unwrap();
        let original_gate = original_repo.tx_gate().await.unwrap();
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let task_handler = handler.clone();
        task_handler
            .begin_pause
            .install(Arc::clone(&reached), Arc::clone(&resume));
        let task_owner = session(1, 1, true);
        let task =
            tokio::spawn(async move { wire(&task_handler, &task_owner, begin_request()).await });

        reached.wait().await;
        db.rename_repo_as(DB, REPO, "renamed", Actor::System)
            .await
            .unwrap();
        db.add_repo_as(
            DB,
            RepoConfig::new(REPO, BoxRepoFactory::in_memory()).add_table(TableConfig::new(TABLE)),
            owner_actor,
        )
        .await
        .unwrap();
        resume.wait().await;
        let DbResponse::TxOpened { tx_handle, .. } = task.await.unwrap() else {
            panic!("begin across the swap must park the opened instance")
        };
        let parked = handler
            .tx_registry()
            .get_owned(tx_handle, &owner.session_id)
            .unwrap();
        let bound_gate = parked.bound_repo().unwrap().tx_gate().await.unwrap();
        let replacement_gate = db
            .get_db(DB)
            .unwrap()
            .get_repo(REPO)
            .unwrap()
            .tx_gate()
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&original_gate, &bound_gate));
        assert!(!Arc::ptr_eq(&replacement_gate, &bound_gate));
        let mut by_name = Batch::new();
        by_name.query(
            "read",
            shamir_query_builder::Query::with_repo(REPO, TABLE)
                .build()
                .expect("read query"),
        );
        let mut by_name = by_name.build();
        declare_live_scopes(db.as_ref(), DB, &mut by_name).await;
        assert!(matches!(
            wire(
                &handler,
                &owner,
                DbRequest::TxExecute {
                    query_version: CURRENT_QUERY_LANG_VERSION,
                    db: DB.into(),
                    tx_handle,
                    batch: by_name,
                },
            )
            .await,
            DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::TxWrongRepo
        ));
        assert!(matches!(
            wire(
                &handler,
                &owner,
                DbRequest::TxExecute {
                    query_version: CURRENT_QUERY_LANG_VERSION,
                    db: DB.into(),
                    tx_handle,
                    batch: Batch::new().build(),
                },
            )
            .await,
            DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::TxNotFound
        ));

        let tx_handle = match wire(&handler, &owner, begin_request()).await {
            DbResponse::TxOpened { tx_handle, .. } => tx_handle,
            response => panic!("control begin: {response:?}"),
        };
        assert!(matches!(
            wire(
                &handler,
                &owner,
                DbRequest::TxRollback {
                    db: DB.into(),
                    tx_handle,
                },
            )
            .await,
            DbResponse::TxRolledBack { .. }
        ));
        assert!(handler.tx_registry().is_empty());
    })
    .await
    .expect("begin scenario timeout");
    guard.mark("begin parked the repository it opened on");
}

/// Bound repository survives rename and releases its row lock. Default current-thread runtime, matching tx_release_tests. Kills by-name-commit and commit-does-not-release.
/// A commit addressed to the parked repository NAME is refused with a typed error when the name
/// no longer resolves to the repository the transaction began on, and the record locks are
/// released through the releaser bound to the parked repository (the waiter blocked on the old
/// store proceeds). Mutant: committing by name without the identity check lands the write in the
/// replacement; leaking the locks on the refusal leaves the waiter blocked.
async fn refused_after_rename(recreate: bool, _expected: &str, label: &str) {
    let guard = FlakeGuard::with_watchdog(label, TIMEOUT);
    tokio::time::timeout(TIMEOUT, async {
        let (db, handler, actor) = fixture().await;
        let owner = session(1, 1, true);
        let admin = session(9, 9, true);
        let _key = seed_row(&handler, &admin, 1).await;
        let scope = repo_scope(db.as_ref()).await;
        let id = begin_locked_wire(&handler, &owner, &scope, 1).await;
        let pending = spawn_waiter(&Arc::new(handler.clone()), session(2, 2, true), &scope, 1);
        tokio::task::yield_now().await;
        assert!(!pending.is_finished());
        db.rename_repo_as(DB, REPO, "renamed", Actor::System)
            .await
            .unwrap();
        if recreate {
            db.add_repo_as(
                DB,
                RepoConfig::new(REPO, BoxRepoFactory::in_memory())
                    .add_table(TableConfig::new(TABLE)),
                actor,
            )
            .await
            .unwrap();
        }
        let DbResponse::Error { fault } = wire(&handler, &owner, commit_request(id)).await else {
            panic!("a commit after the rename must be refused");
        };
        let (_, _message) = crate::db_handler::db_fault_parts(&fault);
        expect_waiter_proceeds(pending).await;
        let mut read = Batch::new();
        read.query(
            "read",
            shamir_query_builder::Query::with_repo("renamed", TABLE)
                .build()
                .expect("read query"),
        );
        let request = declared_read(db.as_ref(), &read).await;
        let DbResponse::Batch { response } = wire(&handler, &owner, request).await else {
            panic!("renamed read")
        };
        assert_eq!(
            response.results[&shamir_query_types::read::OpSlot(0)]
                .records
                .len(),
            1
        );
        if recreate {
            let mut read = Batch::new();
            read.query(
                "read",
                shamir_query_builder::Query::with_repo(REPO, TABLE)
                    .build()
                    .expect("read query"),
            );
            let request = declared_read(db.as_ref(), &read).await;
            let DbResponse::Batch { response } = wire(&handler, &owner, request).await else {
                panic!("replacement read")
            };
            assert!(response.results[&shamir_query_types::read::OpSlot(0)]
                .records
                .is_empty());
        }
    })
    .await
    .expect("rename scenario timeout");
    guard.mark("refused and released");
}

#[tokio::test]
async fn commit_after_repo_rename_fails_typed_and_releases_the_locks() {
    refused_after_rename(
        false,
        "Repository 'main' not found",
        "commit_after_repo_rename_fails_typed_and_releases_the_locks",
    )
    .await;
}

#[tokio::test]
async fn commit_after_repo_rename_and_recreation_is_refused_not_diverted() {
    refused_after_rename(
        true,
        "changed since the transaction began",
        "commit_after_repo_rename_and_recreation_is_refused_not_diverted",
    )
    .await;
}

/// Every end of a parked transaction releases through this closure, so
/// counting it here covers the awaited, detached and `Drop` paths.
#[tokio::test]
async fn a_lock_release_is_counted_until_it_ends() {
    tokio::time::timeout(TIMEOUT, async {
        let (db, handler, actor) = fixture().await;
        let release = handler.tx_abort_release(DB, REPO);
        let (ctx, _snapshot, _) = db
            .tx_begin_as(actor, DB, REPO, "pessimistic")
            .await
            .unwrap();
        let pending = release(ctx);
        assert_eq!(handler.background_jobs.live(), 1);
        pending.await;
        assert_eq!(handler.background_jobs.live(), 0);
    })
    .await
    .expect("release scenario timed out");
}
