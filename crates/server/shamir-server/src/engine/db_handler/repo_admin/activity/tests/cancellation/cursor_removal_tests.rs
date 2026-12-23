//! Cursor identity-removal regressions for final-page and legacy cancellation paths.
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::{doc, write};
use shamir_query_types::read::ReadQuery;
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse};
use shamir_tx::RepoTxGate;
use shamir_types::access::ResourceMeta;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::cursor_registry::{Cursor, PaginationMode};
use crate::db_handler::handler::ShamirDbHandler;

const TIMEOUT: Duration = Duration::from_secs(120);

fn session(user: u8, sid: u8) -> Session {
    let mut session = Session::new(
        [user; 16],
        format!("user-{user}"),
        SessionPermissions::new(false, false, Vec::new()),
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

async fn wire(handler: &ShamirDbHandler, who: &Session, request: DbRequest) -> DbResponse {
    let bytes = shamir_query_types::wire::codec::wire_encode(&request).unwrap();
    let reply = handler
        .handle(who, &bytes, &ConnectionServices::without_push(0))
        .await
        .unwrap();
    shamir_query_types::wire::codec::wire_decode(&reply).unwrap()
}

fn execute(batch: shamir_query_builder::BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: crate::version::CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch,
    }
}

/// Live scope fence for the fixture repo (`app.main`), built the public
/// write-admission way.
async fn cursor_scopes(db: &ShamirDb) -> Vec<shamir_query_types::read::ScopeTable> {
    let database = db.get_db("app").expect("db exists");
    let repo = database.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    vec![shamir_query_types::read::ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    }]
}

/// Live dictionary resolver (`items.n`) and scope fence for seeding.
async fn seed_scope(
    db: &ShamirDb,
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    use shamir_query_builder::dict::LocalFieldDictionary;
    use shamir_query_types::read::FieldId;
    let database = db.get_db("app").expect("db exists");
    let repo = database.get_repo("main").expect("repo exists");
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
    (
        std::rc::Rc::new(dict),
        shamir_query_types::read::ScopeTable {
            repo: "main".to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

async fn seed_rows(handler: &ShamirDbHandler, owner: &Session) {
    let (resolver, scope) = seed_scope(handler.db()).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch.id(1);
    batch
        .try_insert(
            "rows",
            write::insert("items").rows((0..11).map(|n| doc! { "n" => n })),
            resolver.as_ref(),
        )
        .expect("insert builder");
    assert!(
        matches!(
            wire(handler, owner, execute(batch.build())).await,
            DbResponse::Batch { .. }
        ),
        "fixture insert must be authorized and succeed"
    );
}

/// A 10-row create page over 11 seeded rows has `has_more=true`, registering
/// the cursor; the terminal fetch returns one row and pauses before removal.
/// An id-only removal followed by same-ID replacement must preserve the
/// replacement, while the losing terminal fetch must not return the old page.
#[tokio::test]
async fn final_page_fetch_preserves_replacement_cursor() {
    tokio::time::timeout(TIMEOUT, async {
        let (_db, handler, _) = fixture().await;
        let owner = session(1, 1);
        seed_rows(&handler, &owner).await;
        let replacement_owner = session(2, 2);
        let cursor_id = match handler
            .create_cursor(
                &owner,
                crate::version::CURRENT_QUERY_LANG_VERSION,
                "app",
                ReadQuery::with_repo("main", "items"),
                10,
                cursor_scopes(_db.as_ref()).await,
            )
            .await
        {
            DbResponse::CursorPage { cursor_id, .. } => cursor_id,
            other => panic!("create cursor: {other:?}"),
        };
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler = handler.with_cursor_remove_pause(
            cursor_id.0,
            Arc::clone(&reached),
            Arc::clone(&resume),
        );
        let task_owner = session(1, 1);
        let (fetch_result, _) = tokio::join!(
            async {
                handler
                    .fetch_next(
                        &task_owner,
                        cursor_id,
                        Some(10),
                    )
                    .await
            },
            async {
                tokio::time::timeout(TIMEOUT, reached.wait())
                    .await
                    .expect("fetch removal seam not reached");
                drop(
                    handler
                        .cursor_registry()
                        .remove(cursor_id.0)
                        .expect("remove selected cursor"),
                );
                let snapshot = RepoTxGate::new(0, 12).open_snapshot().await;
                let replacement = Cursor::new(
                    ReadQuery::new("items"),
                    PaginationMode::Offset,
                    snapshot,
                    0,
                    10,
                    replacement_owner.session_id,
                    "app".into(),
                    "main".into(),
                );
                handler
                    .cursor_registry()
                    .register(cursor_id.0, replacement_owner.session_id, replacement, 4)
                    .unwrap();
                tokio::time::timeout(TIMEOUT, resume.wait())
                    .await
                    .expect("resume within bound");
            },
        );
        assert!(matches!(
            fetch_result,
            DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::CursorNotFound
        ));
        assert!(handler
            .cursor_registry()
            .get_owned(cursor_id.0, &replacement_owner.session_id)
            .is_ok());
    })
    .await
    .expect("final-page fetch scenario timed out");
}

/// Legacy CancelCursor handler removal is identity-checked across same-ID reuse.
#[tokio::test]
async fn legacy_cancel_handler_preserves_replacement_cursor() {
    tokio::time::timeout(TIMEOUT, async {
        let (_db, handler, _) = fixture().await;
        let owner = session(1, 1);
        let replacement_owner = session(2, 2);
        let snapshot = RepoTxGate::new(0, 21).open_snapshot().await;
        let old = Cursor::new(
            ReadQuery::new("items"),
            PaginationMode::Offset,
            snapshot,
            0,
            10,
            owner.session_id,
            "app".into(),
            "main".into(),
        );
        handler
            .cursor_registry()
            .register(821, owner.session_id, old, 4)
            .unwrap();
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler =
            handler.with_cursor_remove_pause(821, Arc::clone(&reached), Arc::clone(&resume));
        let task_handler = handler.clone();
        let task_owner = session(1, 1);
        let task =
            tokio::spawn(
                async move { task_handler.cancel_cursor(&task_owner, CursorId(821)).await },
            );
        tokio::time::timeout(TIMEOUT, reached.wait())
            .await
            .expect("cancel removal seam not reached");
        drop(
            handler
                .cursor_registry()
                .remove(821)
                .expect("remove selected cursor"),
        );
        let snapshot = RepoTxGate::new(0, 22).open_snapshot().await;
        let replacement = Cursor::new(
            ReadQuery::new("items"),
            PaginationMode::Offset,
            snapshot,
            0,
            10,
            replacement_owner.session_id,
            "app".into(),
            "main".into(),
        );
        handler
            .cursor_registry()
            .register(821, replacement_owner.session_id, replacement, 4)
            .unwrap();
        resume.wait().await;
        assert!(matches!(
            task.await.unwrap(),
            DbResponse::CursorClosed {
                cursor_id: CursorId(821)
            }
        ));
        assert!(handler
            .cursor_registry()
            .get_owned(821, &replacement_owner.session_id)
            .is_ok());
    })
    .await
    .expect("legacy cancel scenario timed out");
}

#[tokio::test]
/// Round1 CancelCursorAdmin removed activity identity directly without a
/// terminal claim; a gated fetch could still publish/advance. This oracle must
/// fail that old code.
async fn admin_cancel_race_serializes_terminal_claim() {
    let (db, handler, _) = fixture().await;
    let target = session(2, 2);
    let caller = session(3, 3);
    let manage = ResourceMeta::owned_enforced(Actor::User(principal64(caller.user_id)));
    let mut setting = new_map();
    setting.insert(
        "key".to_owned(),
        QueryValue::Str("activity_view_meta".to_owned()),
    );
    let mut record = QueryValue::Map(setting);
    manage.inject_into(&mut record);
    db.system_store()
        .save_setting("activity_view_meta", &record)
        .await
        .expect("grant ActivityView Manage to the caller");

    let cursor_id = 932u64;
    let snapshot = RepoTxGate::new(0, cursor_id).open_snapshot().await;
    let version = snapshot.version();
    let cursor = Cursor::new(
        ReadQuery::new("items"),
        PaginationMode::Offset,
        snapshot,
        version,
        10,
        target.session_id,
        "app".into(),
        "main".into(),
    )
    .with_activity(crate::cursor_registry::CursorActivity {
        session_handle: target.activity_handle(),
        user_id: target.user_id,
        username: target.username.clone(),
        db: "app".into(),
        table: "items".into(),
        pinned_version: version,
        created: std::time::Instant::now(),
    });
    handler
        .cursor_registry()
        .register(cursor_id, target.session_id, cursor, 4)
        .unwrap();

    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_cursor_remove_pause(cursor_id, Arc::clone(&reached), Arc::clone(&resume));
    let admin_handler = handler.clone();
    let admin_caller = session(3, 3);
    let winner = tokio::spawn(async move {
        admin_handler
            .cancel_cursor_admin(&admin_caller, CursorId(cursor_id))
            .await
    });
    let winner_reached = tokio::time::timeout(TIMEOUT, reached.wait()).await.is_ok();
    let contender_handler = handler.clone();
    let contender_caller = session(3, 3);
    let contender = tokio::spawn(async move {
        contender_handler
            .cancel_cursor_admin(&contender_caller, CursorId(cursor_id))
            .await
    });
    let winner_state = handler
        .cursor_registry()
        .get_owned(cursor_id, &target.session_id)
        .expect("cursor remains registered until cleanup");
    let contender_lost_claim = tokio::time::timeout(TIMEOUT, async {
        while winner_state.terminal_close_losers() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok();
    // Always release the winner before assertions, so a failed oracle cannot
    // strand the spawned cancellation task.
    tokio::time::timeout(TIMEOUT, resume.wait())
        .await
        .expect("resume winner within bound");
    let winner_result = tokio::time::timeout(TIMEOUT, winner)
        .await
        .expect("winner task timed out")
        .unwrap();
    let contender_result = tokio::time::timeout(TIMEOUT, contender)
        .await
        .expect("contender task timed out")
        .unwrap();
    assert!(winner_reached, "admin claim reaches cleanup seam");
    assert!(contender_lost_claim, "contender loses terminal claim");
    assert!(matches!(
        winner_result,
        DbResponse::CancelOutcome {
            outcome: shamir_query_types::admin::activity::CancelOutcome::Cancelled
        }
    ));
    assert!(matches!(
        contender_result,
        DbResponse::CancelOutcome {
            outcome: shamir_query_types::admin::activity::CancelOutcome::AlreadyFinished
        }
    ));
}

/// Round-1 admin deletion removed activity identity without claiming terminal
/// state, so it would let this true nonfinal page publish and advance the offset.
/// Create the cursor through the owner path so its snapshot uses the DB repo gate.
#[tokio::test]
async fn cross_user_admin_cancel_blocks_nonfinal_page_publication() {
    let (_db, handler, _) = fixture().await;
    let target = session(1, 1);
    seed_rows(&handler, &target).await;
    let caller = session(3, 3);
    let manage = ResourceMeta::owned_enforced(Actor::User(principal64(caller.user_id)));
    let mut setting = new_map();
    setting.insert(
        "key".to_owned(),
        QueryValue::Str("activity_view_meta".to_owned()),
    );
    let mut record = QueryValue::Map(setting);
    manage.inject_into(&mut record);
    _db.system_store()
        .save_setting("activity_view_meta", &record)
        .await
        .expect("grant ActivityView Manage to caller");

    let (cursor_id, has_more) = match handler
        .create_cursor(
            &target,
            crate::version::CURRENT_QUERY_LANG_VERSION,
            "app",
            ReadQuery::with_repo("main", "items"),
            1,
            cursor_scopes(_db.as_ref()).await,
        )
        .await
    {
        DbResponse::CursorPage {
            cursor_id,
            has_more,
            ..
        } => (cursor_id, has_more),
        other => panic!("create cursor: {other:?}"),
    };
    assert!(has_more, "cursor creation must produce a nonfinal page");
    let cursor = handler
        .cursor_registry()
        .get_owned(cursor_id.0, &target.session_id)
        .expect("owner-created cursor is registered");
    let before_offset = cursor.state().lock().await.offset;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_fetch_before_publish_pause(Arc::clone(&reached), Arc::clone(&resume));
    let fetch_handler = handler.clone();
    let fetch_owner = session(1, 1);
    let fetch = tokio::spawn(async move {
        fetch_handler
            .fetch_next(&fetch_owner, cursor_id, Some(1))
            .await
    });
    let page_built = tokio::time::timeout(TIMEOUT, reached.wait()).await.is_ok();
    let admin = if page_built {
        let admin_handler = handler.clone();
        let admin_caller = session(3, 3);
        Some(tokio::spawn(async move {
            admin_handler
                .cancel_cursor_admin(&admin_caller, cursor_id)
                .await
        }))
    } else {
        None
    };
    let terminal_claimed = if page_built {
        tokio::time::timeout(TIMEOUT, async {
            while !cursor.is_terminal() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .is_ok()
    } else {
        false
    };
    // Always release the page gate before making assertions, even if an oracle fails.
    let resumed = tokio::time::timeout(TIMEOUT, resume.wait()).await.is_ok();
    let fetch_result = tokio::time::timeout(TIMEOUT, fetch)
        .await
        .expect("fetch timed out")
        .expect("fetch task");
    let admin_result = match admin {
        Some(admin) => Some(
            tokio::time::timeout(TIMEOUT, admin)
                .await
                .expect("admin timed out")
                .expect("admin task"),
        ),
        None => None,
    };
    assert!(page_built, "nonfinal fetch reaches page publication gate");
    assert!(
        terminal_claimed,
        "cross-user admin cancellation claims terminal state"
    );
    assert!(resumed, "page publication gate resumes within deadline");
    assert!(matches!(fetch_result,
        DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::CursorNotFound));
    assert!(matches!(
        admin_result.expect("admin ran after page was built"),
        DbResponse::CancelOutcome {
            outcome: shamir_query_types::admin::activity::CancelOutcome::Cancelled
        }
    ));
    assert_eq!(
        cursor.state().lock().await.offset,
        before_offset,
        "losing page cannot advance cursor"
    );
    assert!(handler
        .cursor_registry()
        .get_owned(cursor_id.0, &target.session_id)
        .is_err());
}

#[path = "../../../../tests/receipts/repo_audit/refused_read_coalescing_tests.rs"]
mod refused_read_coalescing_round2;

/// A dropped cancel leaves the removal running, so it stays counted for
/// shutdown until the cursor is gone.
#[tokio::test]
async fn a_dropped_cancel_keeps_its_cursor_cleanup_counted() {
    tokio::time::timeout(TIMEOUT, async {
        let (_db, handler, _) = fixture().await;
        let owner = session(1, 1);
        let snapshot = RepoTxGate::new(0, 23).open_snapshot().await;
        let cursor = Cursor::new(
            ReadQuery::new("items"),
            PaginationMode::Offset,
            snapshot,
            0,
            10,
            owner.session_id,
            "app".into(),
            "main".into(),
        );
        handler
            .cursor_registry()
            .register(823, owner.session_id, cursor, 4)
            .unwrap();
        let reached = Arc::new(tokio::sync::Barrier::new(2));
        let resume = Arc::new(tokio::sync::Barrier::new(2));
        let handler =
            handler.with_cursor_remove_pause(823, Arc::clone(&reached), Arc::clone(&resume));
        let task_handler = handler.clone();
        let task =
            tokio::spawn(async move { task_handler.cancel_cursor(&owner, CursorId(823)).await });
        reached.wait().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(handler.background_jobs.live(), 1);

        resume.wait().await;
        handler
            .background_jobs
            .settle(tokio::time::Instant::now() + TIMEOUT)
            .await
            .expect("the cleanup ends");
    })
    .await
    .expect("dropped cancel scenario timed out");
}
