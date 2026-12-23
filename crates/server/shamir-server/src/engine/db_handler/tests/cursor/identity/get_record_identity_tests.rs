//! GetRecord identity re-check tests around the pre-acquisition pause seam.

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
use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::wire::admin::get_record;
use shamir_query_builder::write::insert;
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, ScopeTable};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;

use crate::byte_budget::ByteBudget;
use crate::db_handler::config::QueryLimitsCap;
use crate::db_handler::handler::ShamirDbHandler;

const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const ALICE_SID: [u8; 32] = [0xAA; 32];
const SEEDED_V: i64 = 42;
const REPLACEMENT_V: i64 = 99;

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
    session.session_id = ALICE_SID;
    session
}

async fn build_handler() -> (ShamirDbHandler, RecordId) {
    let db = tokio::time::timeout(CALL_TIMEOUT, ShamirDb::init_memory())
        .await
        .expect("init must complete within the 120s bound")
        .expect("init ShamirDb");
    let owner = Actor::User(principal64([0xAB; 16]));
    tokio::time::timeout(CALL_TIMEOUT, db.create_db_as("app", owner.clone()))
        .await
        .expect("create_db must complete within the 120s bound")
        .expect("create db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    tokio::time::timeout(CALL_TIMEOUT, db.add_repo_as("app", config, owner))
        .await
        .expect("add_repo must complete within the 120s bound")
        .expect("add repo");
    let handler = ShamirDbHandler::new(Arc::new(db))
        .with_query_limits(QueryLimitsCap::UNLIMITED)
        .with_byte_budget(ByteBudget::unbounded());
    let (resolver, scope) = repo_scope(handler.db(), &["id", "v"]).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch.insert(
        "seed",
        insert("items")
            .row(doc! { "id" => "seed", "v" => SEEDED_V })
            .build(resolver.as_ref())
            .expect("build insert"),
    );
    let response = tokio::time::timeout(
        CALL_TIMEOUT,
        handler
            .db()
            .execute_as(Actor::System, "app", &batch.build()),
    )
    .await
    .expect("seed insert must complete within the 120s bound")
    .expect("seed insert must succeed");
    let seeded = match response.results[&OpSlot(0)].records.first() {
        Some(QueryRecord::Inserted(record)) => record.id.expect("inserted storage id"),
        // Numeric DML output rows carry the assigned id on the Full
        // envelope (field-id wire tag 22).
        Some(QueryRecord::Full(_, Some(id))) => *id,
        other => panic!("expected inserted row, got {other:?}"),
    };
    (handler, seeded)
}

/// Resolver + wire scope fence for `app.main`, built the public way (see
/// `handler/common.rs::repo_scope`).
async fn repo_scope(shamir: &ShamirDb, fields: &[&str]) -> (Rc<dyn FieldResolver>, ScopeTable) {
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
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("zero id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    let scope = ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (Rc::new(dict), scope)
}

/// The 16-byte dictionary-incarnation fence for `app.main`.
async fn main_inc(handler: &ShamirDbHandler) -> [u8; 16] {
    let (_, scope) = repo_scope(handler.db(), &[]).await;
    let mut out = [0u8; 16];
    out.copy_from_slice(&scope.incarnation[..16]);
    out
}

async fn get_record_req(handler: &ShamirDbHandler, id: RecordId) -> DbRequest {
    get_record("app", "main", "items", id, main_inc(handler).await)
}

/// Read the i64 `v` value from an ID-keyed `Full` row body. Rows are
/// field-ID maps now; the name-keyed `get_value_*` accessors only see
/// `Direct`/`Inserted` rows and correctly return `None` here.
async fn full_v(handler: &ShamirDbHandler, record: &QueryRecord) -> Option<i64> {
    let v = repo_scope(handler.db(), &["v"])
        .await
        .0
        .field("v")
        .expect("v interned");
    match record {
        QueryRecord::Full(DVal::Map(map), _) => match map.get(&v) {
            Some(DVal::Int(value)) => Some(*value),
            _ => None,
        },
        _ => None,
    }
}

async fn send(handler: &ShamirDbHandler, session: &Session, request: DbRequest) -> DbResponse {
    let bytes = wire_encode(&request).expect("encode request");
    let conn = ConnectionServices::without_push(0);
    let response = tokio::time::timeout(CALL_TIMEOUT, handler.handle(session, &bytes, &conn))
        .await
        .expect("handle must complete within the 120s bound")
        .expect("handle must succeed");
    wire_decode(&response).expect("decode response")
}

#[tokio::test]
async fn get_record_refuses_when_the_table_is_replaced_between_precheck_and_acquisition() {
    let (handler, seeded) = build_handler().await;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler = handler.with_get_record_identity_pause(Arc::clone(&reached), Arc::clone(&resume));
    let session = alice_session();
    let (response, ()) = tokio::join!(
        async { send(&handler, &session, get_record_req(&handler, seeded).await).await },
        async {
            tokio::time::timeout(CALL_TIMEOUT, reached.wait())
                .await
                .expect("request reaches pause within bound");
            // Reaching this barrier proves the request reached its one-shot pause.
            let db = handler.db().get_db("app").expect("app database");
            let old_table =
                tokio::time::timeout(CALL_TIMEOUT, handler.db().get_table("app", "main", "items"))
                    .await
                    .expect("old table acquisition must complete within bound")
                    .expect("old table must exist");
            let row = tokio::time::timeout(CALL_TIMEOUT, old_table.get(seeded))
                .await
                .expect("row lookup must complete within bound")
                .expect("seeded row must exist");
            tokio::time::timeout(CALL_TIMEOUT, db.drop_table("main", "items"))
                .await
                .expect("drop must complete within bound")
                .expect("drop must succeed");
            tokio::time::timeout(CALL_TIMEOUT, db.create_table("main", "items"))
                .await
                .expect("create must complete within bound")
                .expect("create must succeed");
            let replacement =
                tokio::time::timeout(CALL_TIMEOUT, handler.db().get_table("app", "main", "items"))
                    .await
                    .expect("replacement acquisition must complete within bound")
                    .expect("replacement must exist");
            assert!(replacement
                .set(seeded, &row)
                .await
                .expect("reseed replacement"));
            tokio::time::timeout(CALL_TIMEOUT, resume.wait())
                .await
                .expect("resume within bound");
        },
    );
    match response {
        DbResponse::Error { fault } => {
            assert_eq!(fault.code, WireFaultCode::AccessDenied);
        }
        other => panic!("replacement row must not be returned, got {other:?}"),
    }
    let replacement_response = send(
        &handler,
        &alice_session(),
        get_record_req(&handler, seeded).await,
    )
    .await;
    match replacement_response {
        DbResponse::Record { record } => {
            let got = full_v(&handler, &record).await;
            assert_eq!(got, Some(SEEDED_V));
            assert_ne!(got, Some(REPLACEMENT_V));
        }
        other => panic!("replacement must contain the seeded row, got {other:?}"),
    }
}

#[tokio::test]
async fn get_record_identity_pause_positive_control_returns_the_seeded_row() {
    let (handler, seeded) = build_handler().await;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler = handler.with_get_record_identity_pause(Arc::clone(&reached), Arc::clone(&resume));
    let session = alice_session();
    let (response, ()) = tokio::join!(
        async { send(&handler, &session, get_record_req(&handler, seeded).await).await },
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
        DbResponse::Record { record } => {
            assert_eq!(full_v(&handler, &record).await, Some(SEEDED_V));
        }
        other => panic!("expected seeded Record, got {other:?}"),
    }
}
