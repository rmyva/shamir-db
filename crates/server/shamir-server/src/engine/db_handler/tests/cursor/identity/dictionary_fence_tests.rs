//! A client holding the dictionary of a replaced repository: every request
//! carrying it is refused with `dictionary_mismatch` before anything happens.
//! Client B always re-registers the field names in the opposite order, so an
//! accepted stale write would land under the wrong names.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::{Batch, SourceBuilder, Subscribe};
use shamir_query_builder::cursor::{create_cursor, fetch_next};
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_builder::wire::admin::get_record;
use shamir_query_builder::write::{insert, Insert};
use shamir_query_builder::{ddl, doc, FilterValue};
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};
use shamir_types::types::record_id::RecordId;

use crate::byte_budget::ByteBudget;
use crate::db_handler::config::CursorLimitsCap;
use crate::db_handler::handler::ShamirDbHandler;
use crate::version::CURRENT_QUERY_LANG_VERSION;

const CALL_TIMEOUT: Duration = Duration::from_secs(120);

fn owner() -> Actor {
    Actor::User(principal64([0xAB; 16]))
}

fn session(superuser: bool) -> Session {
    let mut session = Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(superuser, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        UnixNanos::now().as_u64(),
    );
    session.session_id = [0xAA; 32];
    session
}

async fn add_repo(db: &ShamirDb, repo: &str) {
    let config =
        RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo_as("app", config, owner())
        .await
        .expect("add repo");
}

/// Register `fields` (in this order) in the live dictionary of `repo`.
async fn repo_scope(
    db: &ShamirDb,
    repo: &str,
    fields: &[&str],
) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let instance = db.get_db("app").unwrap().get_repo(repo).expect("repo");
    let permit = instance.write_domain().admit().await.expect("admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let manager = instance.repo_interner().await.expect("repo interner");
    let interner = manager.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner.touch_ind(field).expect("touch").into_key();
        dict.touch(field, FieldId::new(key.id()).expect("nonzero id"))
            .expect("dictionary touch");
    }
    let scope = ScopeTable {
        repo: repo.to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (Rc::new(dict), scope)
}

async fn build_handler() -> ShamirDbHandler {
    let db = ShamirDb::init_memory().await.expect("init ShamirDb");
    db.create_db_as("app", owner()).await.expect("create db");
    add_repo(&db, "main").await;
    add_repo(&db, "other").await;
    ShamirDbHandler::new(Arc::new(db))
        .with_cursor_limits(CursorLimitsCap::UNLIMITED)
        .with_byte_budget(ByteBudget::unbounded())
}

/// Client B replaces `app.main` and registers the names the other way round.
async fn recreate_main(handler: &ShamirDbHandler) -> (Rc<dyn FieldResolver>, ScopeTable) {
    assert!(handler.db().remove_repo("app", "main").await.expect("drop"));
    add_repo(handler.db(), "main").await;
    repo_scope(handler.db(), "main", &["b", "a"]).await
}

async fn rows(handler: &ShamirDbHandler, repo: &str) -> usize {
    let mut batch = Batch::new();
    batch.query(
        "all",
        Query::with_repo(repo, "items").build().expect("query"),
    );
    let response = handler
        .db()
        .execute_as(Actor::System, "app", &batch.build())
        .await
        .expect("count rows");
    response.results[&OpSlot(0)].records.len()
}

fn row_insert(repo: &str, resolver: &Rc<dyn FieldResolver>) -> shamir_query_types::write::InsertOp {
    Insert::with_repo(repo, "items")
        .row(doc! { "a" => 1_i64, "b" => 2_i64 })
        .build(resolver.as_ref())
        .expect("insert builds")
}

async fn send(handler: &ShamirDbHandler, session: &Session, request: DbRequest) -> DbResponse {
    let bytes = wire_encode(&request).expect("encode request");
    let conn = ConnectionServices::without_push(0);
    let response = tokio::time::timeout(CALL_TIMEOUT, handler.handle(session, &bytes, &conn))
        .await
        .expect("handle within bound")
        .expect("handle succeeds");
    wire_decode(&response).expect("decode response")
}

async fn execute(handler: &ShamirDbHandler, batch: BatchRequest) -> DbResponse {
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch,
    };
    send(handler, &session(false), request).await
}

fn assert_fault(response: DbResponse, expected: WireFaultCode) {
    match response {
        DbResponse::Error { fault } => assert_eq!(fault.code, expected),
        other => panic!("expected a {expected:?} refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_stale_write_after_recreation_is_refused_and_writes_nothing() {
    let handler = build_handler().await;
    let (resolver, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    recreate_main(&handler).await;

    let mut batch = Batch::new();
    batch.insert("row", row_insert("main", &resolver));
    batch.scopes([scope]);
    let response = execute(&handler, batch.build()).await;
    assert!(
        matches!(response, DbResponse::Error { ref fault }
            if fault.code == WireFaultCode::DictionaryMismatch && fault.repo == Some(0)),
        "stale pinned repository should report its scope slot: {response:?}"
    );
    assert_eq!(rows(&handler, "main").await, 0);
}

#[tokio::test]
async fn one_stale_scope_refuses_the_whole_batch() {
    let handler = build_handler().await;
    let (other_resolver, other_scope) = repo_scope(handler.db(), "other", &["a", "b"]).await;
    let (resolver, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    recreate_main(&handler).await;

    let mut batch = Batch::new();
    let first = batch.insert("first", row_insert("other", &other_resolver));
    batch.insert_after("second", row_insert("main", &resolver), &[&first]);
    // Scope slot 0 is live; slot 1 (main) was replaced.
    batch.scopes([other_scope, scope]);
    let response = execute(&handler, batch.build()).await;
    assert!(
        matches!(response, DbResponse::Error { ref fault }
            if fault.code == WireFaultCode::DictionaryMismatch && fault.repo == Some(1)),
        "second stale declared repository should report slot 1: {response:?}"
    );
    assert_eq!(rows(&handler, "other").await, 0);
    assert_eq!(rows(&handler, "main").await, 0);
}

#[tokio::test]
async fn field_ids_without_their_scope_are_refused_before_anything_runs() {
    let handler = build_handler().await;
    let (resolver, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    let (other_resolver, _) = repo_scope(handler.db(), "other", &["a", "b"]).await;

    let mut read = Batch::new();
    read.query(
        "filtered",
        Query::from("items")
            .with_scope(resolver.clone())
            .where_eq("a", 1_i64)
            .build()
            .expect("query"),
    );
    assert_fault(
        execute(&handler, read.build()).await,
        WireFaultCode::UnknownRepoScope,
    );

    let mut writes = Batch::new();
    let first = writes.insert("declared", row_insert("main", &resolver));
    writes.insert_after(
        "undeclared",
        row_insert("other", &other_resolver),
        &[&first],
    );
    writes.scopes([scope]);
    assert_fault(
        execute(&handler, writes.build()).await,
        WireFaultCode::UnknownRepoScope,
    );
    assert_eq!(rows(&handler, "main").await, 0);
}

#[tokio::test]
async fn a_stale_for_each_body_and_stored_call_are_refused() {
    let handler = build_handler().await;
    let (resolver, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    recreate_main(&handler).await;

    let mut body = Batch::new();
    body.insert(
        "row",
        insert("items")
            .row(doc! { "a" => 1_i64 })
            .build(resolver.as_ref())
            .expect("insert builds"),
    );
    let mut looped = Batch::new();
    looped.for_each(
        "loop",
        FilterValue::Array(vec![FilterValue::Int(1)]),
        0,
        body.build(),
    );
    looped.scopes([scope.clone()]);
    assert_fault(
        execute(&handler, looped.build()).await,
        WireFaultCode::DictionaryMismatch,
    );

    let mut call = Batch::new();
    call.call("call", "no_such_function", [FilterValue::Int(1)]);
    call.scopes([scope]);
    assert_fault(
        execute(&handler, call.build()).await,
        WireFaultCode::DictionaryMismatch,
    );
    assert_eq!(rows(&handler, "main").await, 0);
}

async fn begin(handler: &ShamirDbHandler, session: &Session) -> u64 {
    match handler
        .tx_begin(session, CURRENT_QUERY_LANG_VERSION, "app", "main", None)
        .await
    {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        other => panic!("begin failed: {other:?}"),
    }
}

async fn tx_insert(
    handler: &ShamirDbHandler,
    session: &Session,
    handle: u64,
    resolver: &Rc<dyn FieldResolver>,
    scope: ScopeTable,
) -> DbResponse {
    let mut batch = Batch::new();
    batch.insert("row", row_insert("main", resolver));
    batch.scopes([scope]);
    handler
        .tx_execute(
            session,
            CURRENT_QUERY_LANG_VERSION,
            "app",
            handle,
            batch.build(),
        )
        .await
}

/// The tx path's debug frames need a roomier stack than the test default.
fn on_big_stack<Fut: std::future::Future<Output = ()> + 'static>(body: fn() -> Fut) {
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

#[test]
fn a_wrong_scope_leaves_a_healthy_transaction_usable() {
    on_big_stack(healthy_transaction_body);
}

async fn healthy_transaction_body() {
    let handler = build_handler().await;
    let session = session(false);
    let (resolver, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    let handle = begin(&handler, &session).await;
    let mut wrong = scope.clone();
    wrong.incarnation = vec![0; 16];

    assert_fault(
        tx_insert(&handler, &session, handle, &resolver, wrong).await,
        WireFaultCode::DictionaryMismatch,
    );
    assert!(matches!(
        tx_insert(&handler, &session, handle, &resolver, scope).await,
        DbResponse::TxBatch { .. }
    ));
}

#[test]
fn a_transaction_on_a_replaced_repository_is_refused_and_released() {
    on_big_stack(replaced_transaction_body);
}

async fn replaced_transaction_body() {
    let handler = build_handler().await;
    let session = session(false);
    let (resolver, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    let handle = begin(&handler, &session).await;
    assert!(matches!(
        tx_insert(&handler, &session, handle, &resolver, scope.clone()).await,
        DbResponse::TxBatch { .. }
    ));
    recreate_main(&handler).await;

    assert_fault(
        tx_insert(&handler, &session, handle, &resolver, scope).await,
        WireFaultCode::DictionaryMismatch,
    );
    assert!(handler
        .tx_registry
        .get_owned(handle, &session.session_id)
        .is_err());
    assert_eq!(rows(&handler, "main").await, 0);
}

async fn seed(handler: &ShamirDbHandler, resolver: &Rc<dyn FieldResolver>, scope: ScopeTable) {
    let mut batch = Batch::new();
    batch.insert("one", row_insert("main", resolver));
    batch.insert("two", row_insert("main", resolver));
    batch.scopes([scope]);
    handler
        .db()
        .execute_as(owner(), "app", &batch.build())
        .await
        .expect("seed rows");
}

#[tokio::test]
async fn an_open_cursor_ends_when_its_repository_is_replaced() {
    let handler = build_handler().await;
    let session = session(false);
    let (resolver, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    seed(&handler, &resolver, scope.clone()).await;
    let incarnation: [u8; 16] = scope.incarnation.as_slice().try_into().expect("16 bytes");
    let query = Query::with_repo("main", "items").build().expect("query");
    let cursor_id = match send(
        &handler,
        &session,
        create_cursor("app", query, 1, "main", incarnation),
    )
    .await
    {
        DbResponse::CursorPage {
            cursor_id,
            has_more: true,
            ..
        } => cursor_id,
        other => panic!("expected a live cursor, got {other:?}"),
    };
    let (new_resolver, new_scope) = recreate_main(&handler).await;
    seed(&handler, &new_resolver, new_scope).await;

    assert_fault(
        send(&handler, &session, fetch_next(cursor_id, Some(1))).await,
        WireFaultCode::DictionaryMismatch,
    );
    assert_eq!(handler.cursor_registry().len(), 0);
}

#[tokio::test]
async fn cursor_creation_and_point_reads_refuse_a_stale_scope() {
    let handler = build_handler().await;
    let session = session(false);
    let (_, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    let incarnation: [u8; 16] = scope.incarnation.as_slice().try_into().expect("16 bytes");
    recreate_main(&handler).await;

    let query = Query::with_repo("main", "items").build().expect("query");
    assert_fault(
        send(
            &handler,
            &session,
            create_cursor("app", query, 1, "main", incarnation),
        )
        .await,
        WireFaultCode::DictionaryMismatch,
    );
    assert_fault(
        send(
            &handler,
            &session,
            get_record("app", "main", "items", RecordId([1; 16]), incarnation),
        )
        .await,
        WireFaultCode::DictionaryMismatch,
    );
}

#[tokio::test]
async fn a_stale_subscribe_is_refused() {
    let handler = build_handler().await;
    let (_, scope) = repo_scope(handler.db(), "main", &["a", "b"]).await;
    recreate_main(&handler).await;

    let source =
        SourceBuilder::table(shamir_query_types::TableRef::with_repo("main", "items")).build();
    let mut batch = Batch::new();
    batch.subscribe("s", Subscribe::source(source).build());
    batch.scopes([scope]);
    assert_fault(
        execute(&handler, batch.build()).await,
        WireFaultCode::DictionaryMismatch,
    );
}

#[tokio::test]
async fn a_stale_dictionary_touch_registers_nothing() {
    let handler = build_handler().await;
    let (_, scope) = repo_scope(handler.db(), "main", &["a"]).await;
    let incarnation: [u8; 16] = scope.incarnation.as_slice().try_into().expect("16 bytes");
    recreate_main(&handler).await;

    let mut batch = Batch::new();
    batch.op(
        "touch",
        ddl::interner_touch(["late_name"])
            .repo("main")
            .incarnation(incarnation),
    );
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: batch.build(),
    };
    assert_fault(
        send(&handler, &session(true), request).await,
        WireFaultCode::DictionaryMismatch,
    );
    let repo = handler
        .db()
        .get_db("app")
        .unwrap()
        .get_repo("main")
        .unwrap();
    let manager = repo.repo_interner().await.expect("repo interner");
    let interner = manager.get().await.expect("interner");
    assert!(interner.get_ind("late_name").is_none());
}

fn execute_request(batch: &Batch) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: batch.build(),
    }
}

fn whole_read(repo: &str) -> Batch {
    let mut batch = Batch::new();
    batch.query(
        "all",
        Query::with_repo(repo, "items").build().expect("query"),
    );
    batch
}

/// None of these sends a field id, yet every reply is keyed by ids.
#[test]
fn a_read_or_subscription_without_its_dictionary_is_refused() {
    on_big_stack(undeclared_reads_body);
}

async fn undeclared_reads_body() {
    let handler = build_handler().await;
    let (_, scope) = repo_scope(handler.db(), "main", &[]).await;
    let session = session(true);

    let mut changes = Batch::new();
    changes.changes_since("cs", ddl::changes_since(0));
    let mut schema = Batch::new();
    schema.get_table_schema("schema", ddl::get_table_schema("items"));
    let mut describe = Batch::new();
    describe.describe_table("describe", ddl::describe_table("items"));
    let mut nested = Batch::new();
    nested.sub_batch_no_bind("sub", whole_read("main").build());
    let mut looped = Batch::new();
    looped.for_each(
        "loop",
        FilterValue::Array(vec![FilterValue::Int(1)]),
        0,
        whole_read("main").build(),
    );
    let mut call = Batch::new();
    call.call("call", "no_such_function", [FilterValue::Int(1)]);
    let mut subscribe = Batch::new();
    let table = shamir_query_types::TableRef::with_repo("main", "items");
    subscribe.subscribe("s", Subscribe::table(table).deliver_keys().build());

    for mut batch in [
        whole_read("main"),
        changes,
        schema,
        describe,
        nested,
        looped,
        call,
        subscribe,
    ] {
        let response = send(&handler, &session, execute_request(&batch)).await;
        assert!(
            matches!(
                response,
                DbResponse::Error { ref fault }
                    if fault.code == WireFaultCode::DictionaryMismatch && fault.repo == Some(0)
            ),
            "undeclared repo marker should name one-past-end scope slot 0: {response:?}"
        );
        // Declaring the live dictionary gets past the fence.
        batch.scopes([scope.clone()]);
        let response = send(&handler, &session, execute_request(&batch)).await;
        assert!(
            !matches!(
                response,
                DbResponse::Error { ref fault } if fault.code == WireFaultCode::DictionaryMismatch
            ),
            "{response:?}"
        );
    }
}

#[tokio::test]
async fn a_repository_that_is_not_there_keeps_its_own_refusal() {
    let handler = build_handler().await;
    let response = send(
        &handler,
        &session(false),
        execute_request(&whole_read("absent")),
    )
    .await;
    assert!(
        matches!(
            response,
            DbResponse::Error { ref fault } if fault.code != WireFaultCode::DictionaryMismatch
        ),
        "{response:?}"
    );
}

#[test]
fn a_read_without_its_dictionary_leaves_a_transaction_usable() {
    on_big_stack(undeclared_tx_read_body);
}

async fn undeclared_tx_read_body() {
    let handler = build_handler().await;
    let session = session(false);
    let handle = begin(&handler, &session).await;
    let mut read = whole_read("main");
    assert_fault(
        handler
            .tx_execute(
                &session,
                CURRENT_QUERY_LANG_VERSION,
                "app",
                handle,
                read.build(),
            )
            .await,
        WireFaultCode::DictionaryMismatch,
    );
    let (_, scope) = repo_scope(handler.db(), "main", &[]).await;
    read.scopes([scope]);
    let response = handler
        .tx_execute(
            &session,
            CURRENT_QUERY_LANG_VERSION,
            "app",
            handle,
            read.build(),
        )
        .await;
    assert!(
        matches!(response, DbResponse::TxBatch { .. }),
        "{response:?}"
    );
}

/// A right on one table gives the dictionary, so its holder declares it too.
#[tokio::test]
async fn a_table_reader_declares_the_dictionary_as_well() {
    let handler = build_handler().await;
    let (_, scope) = repo_scope(handler.db(), "main", &[]).await;
    for (path, mode) in [
        // A batch needs `Read` on its database as well.
        (ResourcePath::database("app"), 0o715),
        (ResourcePath::store("app", "main"), 0o711),
        (ResourcePath::table("app", "main", "items"), 0o704),
    ] {
        let meta = ResourceMeta {
            owner: Actor::System,
            group: None,
            mode,
        };
        handler
            .db()
            .set_resource_meta(&path, &meta)
            .await
            .expect("meta");
    }
    let mut batch = whole_read("main");
    assert_fault(
        execute(&handler, batch.build()).await,
        WireFaultCode::DictionaryMismatch,
    );
    batch.scopes([scope]);
    let response = execute(&handler, batch.build()).await;
    assert!(
        !matches!(response, DbResponse::Error { .. }),
        "{response:?}"
    );
}
