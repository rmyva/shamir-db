//! CreateCursor identity re-check tests around post-acquisition pause seam.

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
use shamir_query_builder::cursor::create_cursor;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::read::FieldId;
use shamir_query_types::read::QueryRecord;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::DbResponse;
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::write::DVal;

use crate::byte_budget::ByteBudget;
use crate::db_handler::config::CursorLimitsCap;
use crate::db_handler::handler::ShamirDbHandler;

const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const SEEDED_V: i64 = 42;

/// Read the i64 `field` value from an ID-keyed `Full` row body.
fn full_i64(record: &QueryRecord, field: FieldId) -> Option<i64> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => match map.get(&field) {
            Some(DVal::Int(value)) => Some(*value),
            _ => None,
        },
        _ => None,
    }
}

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
    let (resolver, scope) = repo_scope(&db, &["id", "v"]).await;
    let handler = ShamirDbHandler::new(Arc::new(db))
        .with_cursor_limits(CursorLimitsCap::UNLIMITED)
        .with_byte_budget(ByteBudget::unbounded());
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch.insert(
        "seed",
        insert("items")
            .row(doc! { "id" => "seed", "v" => SEEDED_V })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    tokio::time::timeout(
        CALL_TIMEOUT,
        handler.db().execute_as(owner, "app", &batch.build()),
    )
    .await
    .expect("seed within bound")
    .expect("seed row");
    handler
}

async fn send(handler: &ShamirDbHandler, session: &Session) -> DbResponse {
    let request = create_cursor(
        "app",
        Query::with_repo("main", "items").unwrap_build(),
        10,
        "main",
        main_inc(handler.db()).await,
    );
    let bytes = wire_encode(&request).expect("encode request");
    let conn = ConnectionServices::without_push(0);
    let response = tokio::time::timeout(CALL_TIMEOUT, handler.handle(session, &bytes, &conn))
        .await
        .expect("handle within bound")
        .expect("handle succeeds");
    wire_decode(&response).expect("decode response")
}

#[tokio::test]
async fn create_cursor_refuses_when_the_table_is_replaced_during_creation() {
    let handler = build_handler().await;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_create_cursor_identity_pause(Arc::clone(&reached), Arc::clone(&resume));
    let session = alice_session();
    // Rows are ID-keyed Full bodies now; resolve v through the repo
    // dictionary (public fixture path). The refusal path never returns
    // records, so the resolved id itself is unused here.
    let _v = repo_scope(handler.db(), &["v"])
        .await
        .0
        .field("v")
        .expect("v interned");
    let (response, ()) = tokio::join!(async { send(&handler, &session).await }, async {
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
    },);
    match response {
        DbResponse::Error { fault } => {
            assert_eq!(fault.code, WireFaultCode::AccessDenied);
        }
        other => panic!("replacement must be refused without a cursor id: {other:?}"),
    }
}

#[tokio::test]
async fn create_cursor_positive_control_still_opens_when_unchanged() {
    let handler = build_handler().await;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_create_cursor_identity_pause(Arc::clone(&reached), Arc::clone(&resume));
    let session = alice_session();
    // Rows are ID-keyed Full bodies now; resolve v through the repo
    // dictionary (public fixture path).
    let v = repo_scope(handler.db(), &["v"])
        .await
        .0
        .field("v")
        .expect("v interned");
    let (response, ()) = tokio::join!(async { send(&handler, &session).await }, async {
        tokio::time::timeout(CALL_TIMEOUT, reached.wait())
            .await
            .expect("request reaches pause within bound");
        tokio::time::timeout(CALL_TIMEOUT, resume.wait())
            .await
            .expect("resume within bound");
    },);
    match response {
        DbResponse::CursorPage { page, .. } => {
            assert_eq!(page.records.len(), 1);
            assert_eq!(full_i64(&page.records[0], v), Some(SEEDED_V));
        }
        other => panic!("unchanged table must open cursor: {other:?}"),
    }
}
