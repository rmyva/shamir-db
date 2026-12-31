//! W4b: real handler execution, not merely the policy declaration.
//! Red before wiring: the cumulative silent reads succeed and commit the marker.

use std::rc::Rc;
use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::{BatchLimits, BatchRequest, BatchResponse};
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::wire::WireFaultCode;
use shamir_sync::connection::with_reply_room;

use crate::config::QueryLimitsConfig;
use crate::db_handler::config::QueryLimitsCap;
use crate::db_handler::execute::ExecuteCtx;
use crate::db_handler::handler::{DbResponse, ShamirDbHandler};
use crate::version::CURRENT_QUERY_LANG_VERSION;

const CAP: usize = 7_000;

fn session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

async fn execute(handler: &ShamirDbHandler, request: BatchRequest) -> DbResponse {
    handler
        .execute_with_rid(
            &ExecuteCtx::new(&session(), &ConnectionServices::without_push(0), None),
            CURRENT_QUERY_LANG_VERSION,
            "app",
            request,
        )
        .await
}

fn batch_response(response: DbResponse) -> BatchResponse {
    match response {
        DbResponse::Batch { response } => response,
        other => panic!("expected batch response, got {other:?}"),
    }
}

/// Resolver + wire scope fence for `app/main`, built the public way (see
/// `cursor/get_record_tests.rs::repo_scope_named`).
async fn repo_scope(handler: &ShamirDbHandler) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let instance = handler
        .db()
        .get_db("app")
        .expect("db exists")
        .get_repo("main")
        .expect("repo exists");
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
    let key = interner
        .touch_ind("name")
        .expect("interner touch")
        .into_key();
    let id = FieldId::new(key.id()).expect("interner issued a zero id");
    let mut dict = LocalFieldDictionary::new();
    dict.touch("name", id).expect("dictionary touch");
    // The seed rows carry a `payload` field too; intern it so the seed
    // insert lowers through the repo's live dictionary.
    let payload_key = interner
        .touch_ind("payload")
        .expect("payload interner touch")
        .into_key();
    let payload_id = FieldId::new(payload_key.id()).expect("interner issued a zero id");
    dict.touch("payload", payload_id)
        .expect("payload dictionary touch");
    (
        Rc::new(dict),
        ScopeTable {
            repo: "main".to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

async fn fixture(enabled: bool) -> (ShamirDbHandler, ShamirDbHandler) {
    let db = ShamirDb::init_memory().await.expect("init");
    let owner = Actor::User(principal64([0xAB; 16]));
    db.create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory())
            .add_table(TableConfig::new("items"))
            .add_table(TableConfig::new("markers")),
        owner,
    )
    .await
    .expect("repo");
    let db = Arc::new(db);
    let observer =
        ShamirDbHandler::new(Arc::clone(&db)).with_query_limits(QueryLimitsCap::UNLIMITED);
    let (resolver, scope) = repo_scope(&observer).await;
    let mut seed = Batch::new();
    seed.scopes([scope]);
    seed.insert(
        "seed",
        insert("items")
            .row(doc! { "payload" => "x".repeat(4096) })
            .build(resolver.as_ref())
            .expect("seed insert builds"),
    );
    let seeded = batch_response(execute(&observer, seed.build()).await);
    assert_eq!(seeded.results[&OpSlot(0)].records.len(), 1);

    // Exercise the complete operator config -> cap -> runtime policy chain.
    let config = QueryLimitsConfig {
        enforce_result_size: enabled,
        max_result_size_bytes: CAP,
        ..QueryLimitsConfig::default()
    };
    let handler = ShamirDbHandler::new(db).with_query_limits(QueryLimitsCap::from(&config));
    (handler, observer)
}

async fn materializing_batch(handler: &ShamirDbHandler, reads: usize) -> BatchRequest {
    let (resolver, scope) = repo_scope(handler).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch.transactional();
    batch.return_flagged();
    batch.limits(BatchLimits::CEILING);
    let mut previous = batch.insert(
        "marker",
        insert("markers")
            .row(doc! { "name" => "staged" })
            .build(resolver.as_ref())
            .expect("marker insert builds"),
    );
    for index in 0..reads {
        let read = batch.query_silent(
            format!("hidden_{index}"),
            Query::from("items").build().expect("hidden read query"),
        );
        batch.after(&read, &previous);
        previous = read;
    }
    batch.build()
}

async fn marker_count(observer: &ShamirDbHandler) -> usize {
    let (_, scope) = repo_scope(observer).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    batch
        .try_query("markers", Query::from("markers"))
        .expect("query registers");
    batch_response(execute(observer, batch.build()).await).results[&OpSlot(0)]
        .records
        .len()
}

fn assert_committed_marker(response: DbResponse) {
    let response = batch_response(response);
    assert!(response
        .transaction
        .expect("transaction outcome")
        .is_committed());
    assert_eq!(
        response.results.len(),
        1,
        "silent intermediates stay hidden",
    );
    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);
}

#[tokio::test]
async fn server_result_enforcement_cumulative_silent_reads_abort_before_commit() {
    let (handler, observer) = fixture(true).await;
    // Each 4096-byte string plus record/result shells is individually below
    // 7000 bytes; two materializations exceed it. Neither read is returned.
    // The preceding write must roll back, not commit then fail serialization.
    let request = materializing_batch(&handler, 2).await;
    assert!(!request.queries[&OpSlot(1)].return_result);
    assert!(!request.queries[&OpSlot(2)].return_result);
    match execute(&handler, request).await {
        DbResponse::Error { fault } => {
            let (code, _) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "result_too_large")
        }
        other => panic!("expected mid-execution byte-budget error, got {other:?}"),
    }
    assert_eq!(
        marker_count(&observer).await,
        0,
        "no staged write may commit",
    );
}

#[tokio::test]
async fn server_result_enforcement_below_cap_commits_and_filters_intermediate() {
    let (handler, observer) = fixture(true).await;
    assert_committed_marker(execute(&handler, materializing_batch(&handler, 1).await).await);
    assert_eq!(marker_count(&observer).await, 1);
}

#[tokio::test]
async fn server_result_enforcement_false_preserves_over_cap_batch() {
    let (handler, observer) = fixture(false).await;
    assert_committed_marker(execute(&handler, materializing_batch(&handler, 2).await).await);
    assert_eq!(marker_count(&observer).await, 1);
}

/// Insert a marker, then read the long row and show it.
async fn marker_and_long_reply(handler: &ShamirDbHandler, transactional: bool) -> BatchRequest {
    let (resolver, scope) = repo_scope(handler).await;
    let mut batch = Batch::new();
    batch.scopes([scope]);
    if transactional {
        batch.transactional();
    }
    batch.limits(BatchLimits::CEILING);
    let marker = batch.insert(
        "marker",
        insert("markers")
            .row(doc! { "name" => "written" })
            .build(resolver.as_ref())
            .expect("marker insert builds"),
    );
    let read = batch.query("long", Query::from("items").build().expect("read query"));
    batch.after(&read, &marker);
    batch.build()
}

/// Less than the long row takes; the caps of the server and the request allow it.
const ROOM: usize = 3_000;

async fn assert_too_large_for_a_frame(handler: &ShamirDbHandler, request: BatchRequest) {
    match with_reply_room(ROOM, execute(handler, request)).await {
        DbResponse::Error { fault } => assert_eq!(fault.code, WireFaultCode::ResultTooLarge),
        other => panic!("expected the refusal of the size, got {other:?}"),
    }
}

#[tokio::test]
async fn a_transaction_whose_reply_has_no_room_in_a_frame_is_not_committed() {
    let (handler, observer) = fixture(true).await;
    let request = marker_and_long_reply(&handler, true).await;
    assert_too_large_for_a_frame(&handler, request).await;
    assert_eq!(marker_count(&observer).await, 0);

    // The same work with a short reply is committed.
    let request = materializing_batch(&handler, 1).await;
    assert_committed_marker(with_reply_room(ROOM, execute(&handler, request)).await);
    assert_eq!(marker_count(&observer).await, 1);
}

// Each operation commits by itself: the write stays, and every client reads the
// code as an unknown outcome.
#[tokio::test]
async fn a_plain_batch_whose_reply_has_no_room_in_a_frame_has_run() {
    let (handler, observer) = fixture(true).await;
    let request = marker_and_long_reply(&handler, false).await;
    assert_too_large_for_a_frame(&handler, request).await;
    assert_eq!(marker_count(&observer).await, 1);
}
