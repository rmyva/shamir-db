//! FetchNext identity re-check tests around the post-acquisition pause seam.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::cursor::{create_cursor, fetch_next};

use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::read::QueryRecord;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{CursorId, DbResponse, WireFaultCode};
use shamir_query_types::write::DVal;

use crate::byte_budget::ByteBudget;
use crate::db_handler::config::CursorLimitsCap;
use crate::db_handler::handler::ShamirDbHandler;

const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const SEEDED_V: i64 = 42;

/// Resolver + wire scope fence for `app.main`, built the public way (see
/// `handler/common.rs::repo_scope`): touch the fields in the repo interner
/// and mint the write-admission dictionary incarnation. Ops built with the
/// resolver must run in a batch carrying the scope.
async fn repo_scope(
    shamir: &ShamirDb,
    fields: &[&str],
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    let db = shamir.get_db("app").expect("db exists");
    let instance = db.get_repo("main").expect("repo exists");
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
    let mut dict = shamir_query_builder::dict::LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = shamir_query_types::read::FieldId::new(key.id()).expect("zero id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    let scope = shamir_query_types::read::ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (std::rc::Rc::new(dict), scope)
}

/// The 16-byte dictionary-incarnation fence for `app.main`.
async fn main_inc(shamir: &ShamirDb) -> [u8; 16] {
    let (_, scope) = repo_scope(shamir, &[]).await;
    let mut out = [0u8; 16];
    out.copy_from_slice(&scope.incarnation[..16]);
    out
}

fn alice_session() -> Session {
    let mut session = Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        UnixNanos::now().as_u64(),
    );
    session.session_id = [0xAA; 32];
    session
}

async fn build_handler() -> ShamirDbHandler {
    let db = tokio::time::timeout(CALL_TIMEOUT, ShamirDb::init_memory())
        .await
        .expect("init within bound")
        .expect("init ShamirDb");
    let owner = Actor::User(principal64([0xAB; 16]));
    tokio::time::timeout(CALL_TIMEOUT, db.create_db_as("app", owner.clone()))
        .await
        .expect("create db within bound")
        .expect("create db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    tokio::time::timeout(CALL_TIMEOUT, db.add_repo_as("app", config, owner.clone()))
        .await
        .expect("add repo within bound")
        .expect("add repo");
    let handler = ShamirDbHandler::new(Arc::new(db))
        .with_cursor_limits(CursorLimitsCap::UNLIMITED)
        .with_byte_budget(ByteBudget::unbounded());
    let (resolver, scope) = repo_scope(handler.db(), &["id", "v"]).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch.insert(
        "seed-1",
        insert("items")
            .row(doc! { "id" => "seed-1", "v" => SEEDED_V })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    batch.insert(
        "seed-2",
        insert("items")
            .row(doc! { "id" => "seed-2", "v" => 43i64 })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    tokio::time::timeout(
        CALL_TIMEOUT,
        handler.db().execute_as(owner, "app", &batch.build()),
    )
    .await
    .expect("seed within bound")
    .expect("seed rows");
    handler
}

async fn send(
    handler: &ShamirDbHandler,
    session: &Session,
    request: shamir_query_types::wire::DbRequest,
) -> DbResponse {
    let bytes = wire_encode(&request).expect("encode request");
    let conn = ConnectionServices::without_push(0);
    let response = tokio::time::timeout(CALL_TIMEOUT, handler.handle(session, &bytes, &conn))
        .await
        .expect("handle within bound")
        .expect("handle succeeds");
    wire_decode(&response).expect("decode response")
}

async fn create_live_cursor(handler: &ShamirDbHandler, session: &Session) -> CursorId {
    match send(
        handler,
        session,
        create_cursor(
            "app",
            Query::with_repo("main", "items").unwrap_build(),
            1,
            "main",
            main_inc(handler.db()).await,
        ),
    )
    .await
    {
        DbResponse::CursorPage {
            cursor_id,
            has_more: true,
            page,
            ..
        } => {
            assert_eq!(page.records.len(), 1);
            cursor_id
        }
        other => panic!("expected first cursor page with more rows, got {other:?}"),
    }
}

#[tokio::test]
async fn fetch_next_refuses_when_the_table_is_replaced_during_the_fetch() {
    let handler = build_handler().await;
    let session = alice_session();
    let cursor_id = create_live_cursor(&handler, &session).await;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler = handler.with_fetch_identity_pause(Arc::clone(&reached), Arc::clone(&resume));
    let (response, ()) = tokio::join!(
        async { send(&handler, &session, fetch_next(cursor_id, Some(1))).await },
        async {
            tokio::time::timeout(CALL_TIMEOUT, reached.wait())
                .await
                .expect("request reaches pause within bound");
            let db = handler.db().get_db("app").expect("app database");
            tokio::time::timeout(CALL_TIMEOUT, db.drop_table("main", "items"))
                .await
                .expect("drop within bound")
                .expect("drop succeeds");
            tokio::time::timeout(CALL_TIMEOUT, db.create_table("main", "items"))
                .await
                .expect("recreate within bound")
                .expect("recreate succeeds");
            tokio::time::timeout(CALL_TIMEOUT, resume.wait())
                .await
                .expect("resume within bound");
        },
    );
    match response {
        DbResponse::Error { fault } => {
            assert_eq!(fault.code, WireFaultCode::AccessDenied);
        }
        other => panic!("replacement must be refused: {other:?}"),
    }
    assert_eq!(
        handler.cursor_registry().len(),
        0,
        "refused fetch removes the cursor"
    );
    match send(&handler, &session, fetch_next(cursor_id, Some(1))).await {
        DbResponse::Error { fault } => {
            assert_eq!(fault.code, WireFaultCode::CursorNotFound)
        }
        other => panic!("removed cursor must not serve replacement rows: {other:?}"),
    }
}

#[tokio::test]
async fn fetch_next_identity_pause_positive_control_still_serves_the_page() {
    let handler = build_handler().await;
    let session = alice_session();
    let cursor_id = create_live_cursor(&handler, &session).await;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler = handler.with_fetch_identity_pause(Arc::clone(&reached), Arc::clone(&resume));
    let (response, ()) = tokio::join!(
        async { send(&handler, &session, fetch_next(cursor_id, Some(1))).await },
        async {
            tokio::time::timeout(CALL_TIMEOUT, reached.wait())
                .await
                .expect("request reaches pause within bound");
            tokio::time::timeout(CALL_TIMEOUT, resume.wait())
                .await
                .expect("resume within bound");
        },
    );
    match response {
        DbResponse::CursorPage { page, .. } => {
            assert_eq!(page.records.len(), 1);
            let v = repo_scope(handler.db(), &["v"])
                .await
                .0
                .field("v")
                .expect("v interned");
            let got = match &page.records[0] {
                QueryRecord::Full(DVal::Map(map), _) => match map.get(&v) {
                    Some(DVal::Int(value)) => Some(*value),
                    _ => None,
                },
                _ => None,
            };
            assert!(got.is_some());
        }
        other => panic!("unchanged table must serve the page: {other:?}"),
    }
}

// The cursor's table is gone and another holds its name: its rows, or none of
// them reported as the end of the result, are not the cursor's.
#[tokio::test]
async fn fetch_next_refuses_a_table_that_took_the_name_after_the_cursor_opened() {
    let handler = build_handler().await;
    let session = alice_session();
    let cursor_id = create_live_cursor(&handler, &session).await;
    let owner = Actor::User(principal64([0xAB; 16]));
    handler
        .db()
        .drop_table("app", "main", "items")
        .await
        .expect("drop table");
    handler
        .db()
        .add_table_as("app", "main", "items", false, owner)
        .await
        .expect("create table");

    match send(&handler, &session, fetch_next(cursor_id, Some(1))).await {
        DbResponse::Error { fault } => assert_eq!(fault.code, WireFaultCode::UnknownTable),
        other => panic!("another table must not be served: {other:?}"),
    }
    assert_eq!(handler.cursor_registry().len(), 0);
}
