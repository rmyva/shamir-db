//! A subscription delivery is held to what a request is held to; a cursor
//! refusal does not tell a closed table from an absent one.

use std::any::Any;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::{ConnectionServices, PushRejected, PushSink};
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::{Batch, SourceBuilder, Subscribe};
use shamir_query_builder::cursor::create_cursor;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::filter::{eq, or, regex};
use shamir_query_builder::query::Query;
use shamir_query_builder::write::Insert;
use shamir_query_types::batch::SubBatchOp;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use shamir_query_types::subscription_wire::{
    decode_push, decode_subscription_data, PushKind, SubscriptionData, SubscriptionPush,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};
use shamir_query_types::TableRef;

use crate::db_handler::config::{NodeMode, QueryLimitsCap};
use crate::db_handler::handler::ShamirDbHandler;
use crate::subscriptions::SubscriptionRegistry;
use crate::version::CURRENT_QUERY_LANG_VERSION;

const CALL_TIMEOUT: Duration = Duration::from_secs(60);

fn session(id: u8, superuser: bool) -> Session {
    Session::new(
        [id; 16],
        "alice".into(),
        SessionPermissions::new(superuser, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        UnixNanos::now().as_u64(),
    )
}

/// `app.main` with the tables `items` and `log`, owned by user `0xAB`.
async fn database() -> Arc<ShamirDb> {
    let db = ShamirDb::init_memory().await.expect("init ShamirDb");
    let owner = Actor::User(principal64([0xAB; 16]));
    db.create_db_as("app", owner.clone())
        .await
        .expect("create db");
    let config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("items"))
        .add_table(TableConfig::new("log"));
    db.add_repo_as("app", config, owner)
        .await
        .expect("add repo");
    Arc::new(db)
}

async fn main_scope(db: &ShamirDb) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let instance = db.get_db("app").unwrap().get_repo("main").expect("repo");
    let permit = instance.write_domain().admit().await.expect("admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let manager = instance.repo_interner().await.expect("repo interner");
    let interner = manager.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    let key = interner.touch_ind("a").expect("touch").into_key();
    dict.touch("a", FieldId::new(key.id()).expect("nonzero id"))
        .expect("dictionary touch");
    let scope = ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    (Rc::new(dict), scope)
}

async fn send(
    handler: &ShamirDbHandler,
    session: &Session,
    conn: &ConnectionServices,
    request: DbRequest,
) -> DbResponse {
    let bytes = wire_encode(&request).expect("encode request");
    let response = tokio::time::timeout(CALL_TIMEOUT, handler.handle(session, &bytes, conn))
        .await
        .expect("handle within bound")
        .expect("handle succeeds");
    wire_decode(&response).expect("decode response")
}

/// `Subscribe` to `items` with `deliver`, as a superuser.
async fn subscribe(
    handler: &ShamirDbHandler,
    conn: &ConnectionServices,
    deliver: Batch,
    scope: ScopeTable,
) -> DbResponse {
    let source = SourceBuilder::table(TableRef::with_repo("main", "items")).build();
    let mut batch = Batch::new();
    batch.subscribe(
        "s",
        Subscribe::source(source)
            .deliver_batch(SubBatchOp {
                batch: deliver.build(),
                bind: Default::default(),
            })
            .build(),
    );
    batch.scopes([scope]);
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: batch.build(),
    };
    send(handler, &session(1, true), conn, request).await
}

fn inserting_into(table: &str, resolver: &Rc<dyn FieldResolver>) -> Batch {
    let mut batch = Batch::new();
    batch.insert(
        "i",
        Insert::with_repo("main", table)
            .row(doc! { "a" => 1_i64 })
            .build(resolver.as_ref())
            .expect("insert builds"),
    );
    batch
}

fn assert_fault(response: DbResponse, expected: WireFaultCode) {
    match response {
        DbResponse::Error { fault } => assert_eq!(fault.code, expected),
        other => panic!("expected a {expected:?} refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_delivery_may_not_write_into_its_own_source() {
    let handler = ShamirDbHandler::new(database().await);
    let (resolver, scope) = main_scope(handler.db()).await;
    let conn = ConnectionServices::without_push(0);
    let looped = inserting_into("items", &resolver);
    assert_fault(
        subscribe(&handler, &conn, looped, scope.clone()).await,
        WireFaultCode::UnsupportedOperation,
    );
    let elsewhere = inserting_into("log", &resolver);
    let response = subscribe(&handler, &conn, elsewhere, scope).await;
    assert!(matches!(response, DbResponse::Batch { .. }), "{response:?}");
}

#[tokio::test]
async fn a_read_only_node_refuses_a_delivery_that_writes() {
    let handler = ShamirDbHandler::new(database().await).with_node_mode(NodeMode::ReadOnly);
    let (resolver, scope) = main_scope(handler.db()).await;
    let conn = ConnectionServices::without_push(0);
    assert_fault(
        subscribe(&handler, &conn, inserting_into("log", &resolver), scope).await,
        WireFaultCode::ReadOnlyReplica,
    );
}

struct FrameSink(mpsc::Sender<SubscriptionPush>);

impl PushSink for FrameSink {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        let frame = decode_push(&frame).map_err(|_| PushRejected)?;
        self.0.try_send(frame).map_err(|_| PushRejected)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delivery_runs_under_the_operator_limits() {
    let handler = ShamirDbHandler::new(database().await).with_query_limits(QueryLimitsCap {
        max_queries_per_batch: 1,
        ..QueryLimitsCap::UNLIMITED
    });
    let (resolver, scope) = main_scope(handler.db()).await;
    let (frames, mut observed) = mpsc::channel(16);
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(Arc::new(FrameSink(frames))),
        extensions: Some(registry as Arc<dyn Any + Send + Sync>),
    };
    // Two queries: one more than the operator allows.
    let mut deliver = Batch::new();
    for alias in ["x", "y"] {
        deliver.query(
            alias,
            Query::with_repo("main", "log").build().expect("query"),
        );
    }
    let response = subscribe(&handler, &conn, deliver, scope).await;
    assert!(matches!(response, DbResponse::Batch { .. }), "{response:?}");

    let mut write = inserting_into("items", &resolver);
    write.scopes([main_scope(handler.db()).await.1]);
    let written = handler
        .db()
        .execute_as(Actor::System, "app", &write.build())
        .await
        .expect("write");
    assert!(written.results.contains_key(&OpSlot(0)));

    let data = tokio::time::timeout(CALL_TIMEOUT, async {
        loop {
            let frame = observed.recv().await.expect("subscription stream");
            if frame.kind == PushKind::Event {
                break frame.data.expect("event data");
            }
        }
    })
    .await
    .expect("delivery");
    let delivered = decode_subscription_data(&data).expect("subscription data");
    assert!(
        !matches!(delivered, SubscriptionData::ReactiveSuccess(_)),
        "{delivered:?}"
    );
}

#[tokio::test]
async fn a_cursor_refusal_is_the_same_for_a_closed_and_an_absent_table() {
    let handler = ShamirDbHandler::new(database().await);
    // The stranger reaches the repository; `items` stays owner-only.
    for path in [
        ResourcePath::database("app"),
        ResourcePath::store("app", "main"),
    ] {
        let traverse = ResourceMeta {
            owner: Actor::System,
            group: None,
            mode: 0o755,
        };
        handler
            .db()
            .set_resource_meta(&path, &traverse)
            .await
            .expect("traverse");
    }
    let conn = ConnectionServices::without_push(0);
    // A dictionary incarnation that is not the repository's.
    for table in ["items", "absent"] {
        let query = Query::with_repo("main", table).build().expect("query");
        let request = create_cursor("app", query, 1, "main", [0; 16]);
        assert_fault(
            send(&handler, &session(0xCD, false), &conn, request).await,
            WireFaultCode::UnknownTable,
        );
    }
}

#[tokio::test]
async fn an_oversized_subscription_is_refused() {
    let handler = ShamirDbHandler::new(database().await);
    let conn = ConnectionServices::without_push(0);
    let source = |table: String| SourceBuilder::table(TableRef::with_repo("main", table)).build();
    let too_many = (0..65).map(|_| source("items".into())).collect::<Vec<_>>();
    let too_long = vec![source("t".repeat(300 * 1024))];
    for sources in [too_many, too_long] {
        let mut batch = Batch::new();
        batch.subscribe("s", Subscribe::sources(sources).build());
        batch.scopes([main_scope(handler.db()).await.1]);
        let request = DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "app".into(),
            batch: batch.build(),
        };
        assert_fault(
            send(&handler, &session(1, true), &conn, request).await,
            WireFaultCode::Validation,
        );
    }
}

#[tokio::test]
async fn an_oversized_cursor_query_is_refused() {
    let handler = ShamirDbHandler::new(database().await);
    let (resolver, scope) = main_scope(handler.db()).await;
    let conn = ConnectionServices::without_push(0);
    let mut query = Query::with_repo("main", "items").build().expect("query");
    query.r#where = Some(eq(resolver.as_ref(), "a", "x".repeat(300 * 1024)).expect("filter"));
    let incarnation: [u8; 16] = scope.incarnation.try_into().expect("16 bytes");
    let request = create_cursor("app", query, 1, "main", incarnation);
    assert_fault(
        send(&handler, &session(1, true), &conn, request).await,
        WireFaultCode::Validation,
    );
}

/// Exactly 64 sources are accepted: the cap is inclusive, not one below.
#[tokio::test]
async fn a_subscription_with_64_sources_is_accepted() {
    let handler = ShamirDbHandler::new(database().await);
    // A subscribe needs a push channel and a registry, or activation is a
    // no-op and no grant is ever minted.
    let (frames, _observed) = mpsc::channel(16);
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(Arc::new(FrameSink(frames))),
        extensions: Some(registry as Arc<dyn Any + Send + Sync>),
    };
    // Exactly at the 64-source cap (`MAX_SUBSCRIPTION_SOURCES`).
    let source = SourceBuilder::table(TableRef::with_repo("main", "items")).build();
    let mut batch = Batch::new();
    batch.subscribe("s", Subscribe::sources(vec![source; 64]).build());
    batch.scopes([main_scope(handler.db()).await.1]);
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: batch.build(),
    };
    let response = send(&handler, &session(1, true), &conn, request).await;
    let DbResponse::Batch { response } = response else {
        panic!("expected a Batch reply with subscribe grant, got {response:?}");
    };
    assert!(
        response.results.values().any(|result| {
            matches!(
                result.value.as_ref(),
                Some(shamir_query_types::read::query_result::QueryResultValue::Grant(
                    shamir_query_types::subscription_wire::SubscriptionResultValue::Subscribe(grant)
                )) if grant.sub.is_some() && grant.error.is_none()
            )
        }),
        "expected successful subscribe grant, got {response:?}"
    );
}

/// A 200 KiB query payload stays within the 256 KiB retained-query budget.
#[tokio::test]
async fn a_cursor_query_with_200_kib_payload_is_accepted() {
    let handler = ShamirDbHandler::new(database().await);
    let (resolver, scope) = main_scope(handler.db()).await;
    let conn = ConnectionServices::without_push(0);
    let mut query = Query::with_repo("main", "items").build().expect("query");
    query.r#where = Some(eq(resolver.as_ref(), "a", "x".repeat(200 * 1024)).expect("filter"));
    let incarnation: [u8; 16] = scope.incarnation.try_into().expect("16 bytes");
    let encoded_len = wire_encode(&query).expect("encode query").len();
    assert!(
        encoded_len <= 256 * 1024,
        "serialized query is {encoded_len} bytes"
    );
    let request = create_cursor("app", query, 1, "main", incarnation);
    let response = send(&handler, &session(1, true), &conn, request).await;
    assert!(
        matches!(response, DbResponse::CursorPage { .. }),
        "{response:?}"
    );
}

#[tokio::test]
async fn a_cursor_query_is_held_to_the_pattern_limit() {
    let handler = ShamirDbHandler::new(database().await);
    let (resolver, scope) = main_scope(handler.db()).await;
    let conn = ConnectionServices::without_push(0);
    let patterns = (0..65).map(|i| regex(resolver.as_ref(), "a", format!("a{i}")).expect("filter"));
    let mut query = Query::with_repo("main", "items").build().expect("query");
    query.r#where = Some(or(patterns));
    let incarnation: [u8; 16] = scope.incarnation.try_into().expect("16 bytes");
    let request = create_cursor("app", query, 1, "main", incarnation);
    assert_fault(
        send(&handler, &session(1, true), &conn, request).await,
        WireFaultCode::Validation,
    );
}
