//! A subscription delivery is held to what a request is held to; a cursor
//! refusal does not tell a closed table from an absent one.

use std::any::Any;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::{
    ConnectionServices, PreparedPush, PushRejected, PushSink,
};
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
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot, ReadQuery, ScopeTable};
use shamir_query_types::subscribe::SubscribeOp;
use shamir_query_types::subscription_wire::{
    decode_push, decode_subscription_data, PushKind, SubscriptionData, SubscriptionPush,
    SubscriptionResultValue,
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
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let frame = decode_push(&frame).map_err(|_| PushRejected)?;
        let tx = &self.0;
        let mut retained = Some(frame);
        Ok(Box::new(move || {
            let frame = retained.take().ok_or(PushRejected)?;
            match tx.try_send(frame) {
                Ok(()) => Ok(()),
                Err(err) => {
                    retained = Some(err.into_inner());
                    Err(PushRejected)
                }
            }
        }))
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

/// A `SubscribeOp` over the valid `main.items` source whose serialized size
/// measures exactly `target` bytes, via the equality literal its source
/// filter carries. Sized by the REAL `wire_encode` the prevalidator measures
/// with (`retained_size::fits` on the op), with the probe literal drawn from
/// the same MessagePack `str32` length class as the final padding, so the
/// measured overhead transfers exactly. The padding lives in a supported
/// `eq` filter — never in a fake table name, so no table-existence check is
/// disturbed.
fn subscribe_op_sized_to(resolver: &Rc<dyn FieldResolver>, target: usize) -> SubscribeOp {
    let source = |literal: String| {
        SourceBuilder::table(TableRef::with_repo("main", "items"))
            .filter(eq(resolver.as_ref(), "a", literal).expect("filter"))
            .build()
    };
    let probe = "x".repeat(0x1_0000);
    let overhead = wire_encode(&Subscribe::source(source(probe.clone())).build())
        .expect("encode probe op")
        .len()
        - probe.len();
    let op = Subscribe::source(source("x".repeat(target - overhead))).build();
    let encoded_len = wire_encode(&op).expect("encode op").len();
    assert_eq!(
        encoded_len, target,
        "serialized op must measure exactly {target} bytes"
    );
    op
}

/// Send one top-level `Subscribe` op as a superuser with a push channel and
/// a registry, and decode the generic grant slot exactly like the 64-source
/// test.
async fn subscribe_op(
    handler: &ShamirDbHandler,
    conn: &ConnectionServices,
    op: SubscribeOp,
) -> DbResponse {
    let mut batch = Batch::new();
    batch.subscribe("s", op);
    batch.scopes([main_scope(handler.db()).await.1]);
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: batch.build(),
    };
    let response = send(handler, &session(1, true), conn, request).await;
    let DbResponse::Batch { mut response } = response else {
        return response;
    };
    for result in response.results.values_mut() {
        if result.value.is_some() {
            result
                .resolve_value(QueryResultValueKind::Grant)
                .expect("slot value is a typed grant");
        }
    }
    DbResponse::Batch { response }
}

/// Exactly 256 KiB of serialized `SubscribeOp` is accepted: the
/// retained-op budget is inclusive, and a supported padded `eq` filter is
/// what carries the size.
#[tokio::test]
async fn a_subscription_op_at_the_256_kib_boundary_is_accepted() {
    let handler = ShamirDbHandler::new(database().await);
    let (resolver, _scope) = main_scope(handler.db()).await;
    // A subscribe needs a push channel and a registry, or activation is a
    // no-op and no grant is ever minted.
    let (frames, _observed) = mpsc::channel(16);
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(Arc::new(FrameSink(frames))),
        extensions: Some(registry as Arc<dyn Any + Send + Sync>),
    };
    let op = subscribe_op_sized_to(&resolver, 256 * 1024);
    let response = subscribe_op(&handler, &conn, op).await;
    let DbResponse::Batch { response } = response else {
        panic!("expected a Batch reply with subscribe grant, got {response:?}");
    };
    let grants = response
        .results
        .values()
        .filter_map(|result| match result.value.as_ref() {
            Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant))) => Some(grant),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(grants.len(), 1, "exactly one subscribe grant: {response:?}");
    let grant = grants[0];
    assert!(grant.sub.is_some(), "expected successful grant: {grant:?}");
    assert!(grant.error.is_none(), "expected no error: {grant:?}");
}

/// One byte past the 256 KiB retained-op budget is refused in prevalidation.
#[tokio::test]
async fn a_subscription_op_one_byte_past_the_256_kib_boundary_is_refused() {
    let handler = ShamirDbHandler::new(database().await);
    let (resolver, _scope) = main_scope(handler.db()).await;
    let conn = ConnectionServices::without_push(0);
    let op = subscribe_op_sized_to(&resolver, 256 * 1024 + 1);
    assert_fault(
        subscribe_op(&handler, &conn, op).await,
        WireFaultCode::Validation,
    );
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
    let DbResponse::Batch { mut response } = response else {
        panic!("expected a Batch reply with subscribe grant, got {response:?}");
    };
    // The grant arrives as a generic-decoded value slot; resolve it explicitly
    // as a typed grant before inspecting it.
    for result in response.results.values_mut() {
        if result.value.is_some() {
            result
                .resolve_value(QueryResultValueKind::Grant)
                .expect("slot value is a typed grant");
        }
    }
    let grants = response
        .results
        .values()
        .filter_map(|result| match result.value.as_ref() {
            Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant))) => Some(grant),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(grants.len(), 1, "exactly one subscribe grant: {response:?}");
    let grant = grants[0];
    assert!(grant.sub.is_some(), "expected successful grant: {grant:?}");
    assert!(grant.error.is_none(), "expected no error: {grant:?}");
    assert_eq!(grant.sources_count, 64);
}

/// The LOWER edge of the same source-count contract the 64-source test
/// pins: prevalidation bounds only the upper side (at most 64 sources), so
/// a subscription with ZERO sources is admitted — no per-source table or
/// access checks fire. Activation is traced end to end with none: an empty
/// source list yields no repos, no changefeed attach and no vector-first
/// target (the watch opens empty, the activation barrier still releases,
/// and the bridge then self-closes once `wait_for_closed(&[])` resolves
/// immediately) — but the batch response's grant is minted synchronously by
/// the handler, and it carries `sources_count == 0` with a live sub id.
#[tokio::test]
async fn a_subscription_with_no_sources_is_accepted() {
    let handler = ShamirDbHandler::new(database().await);
    let (frames, _observed) = mpsc::channel(16);
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(Arc::new(FrameSink(frames))),
        extensions: Some(registry as Arc<dyn Any + Send + Sync>),
    };
    let mut batch = Batch::new();
    batch.subscribe("s", Subscribe::sources(Vec::new()).build());
    batch.scopes([main_scope(handler.db()).await.1]);
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch: batch.build(),
    };
    let response = send(&handler, &session(1, true), &conn, request).await;
    let DbResponse::Batch { mut response } = response else {
        panic!("expected a Batch reply with subscribe grant, got {response:?}");
    };
    for result in response.results.values_mut() {
        if result.value.is_some() {
            result
                .resolve_value(QueryResultValueKind::Grant)
                .expect("slot value is a typed grant");
        }
    }
    let grants = response
        .results
        .values()
        .filter_map(|result| match result.value.as_ref() {
            Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant))) => Some(grant),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(grants.len(), 1, "exactly one subscribe grant: {response:?}");
    let grant = grants[0];
    assert!(grant.sub.is_some(), "expected successful grant: {grant:?}");
    assert!(grant.error.is_none(), "expected no error: {grant:?}");
    assert_eq!(grant.sources_count, 0);
}

/// A query over `items` whose serialized size measures exactly `target`
/// bytes, plus the exact equality literal it filters `a` on. The padding
/// literal is sized by measuring `wire_encode` with a probe literal from
/// the same MessagePack `str` length class (`str32`, > 0xFFFF bytes) as
/// the final padding, so the measured overhead transfers exactly.
fn cursor_query_sized_to(resolver: &Rc<dyn FieldResolver>, target: usize) -> (ReadQuery, String) {
    let probe = "x".repeat(0x1_0000);
    let mut query = Query::with_repo("main", "items").build().expect("query");
    query.r#where = Some(eq(resolver.as_ref(), "a", probe.clone()).expect("filter"));
    let overhead = wire_encode(&query).expect("encode probe query").len() - probe.len();
    let literal = "x".repeat(target - overhead);
    query.r#where = Some(eq(resolver.as_ref(), "a", literal.clone()).expect("filter"));
    let encoded_len = wire_encode(&query).expect("encode query").len();
    assert_eq!(
        encoded_len, target,
        "serialized query must measure exactly {target} bytes"
    );
    (query, literal)
}

/// Two identical rows in `items` whose `a` matches the boundary query's
/// equality literal, so a `page_len = 1` cursor has a second page.
async fn seed_two_rows(
    handler: &ShamirDbHandler,
    resolver: &Rc<dyn FieldResolver>,
    scope: ScopeTable,
    a: String,
) {
    let mut batch = Batch::new();
    batch.insert(
        "seed",
        Insert::with_repo("main", "items")
            .rows([doc! { "a" => a.clone() }, doc! { "a" => a }])
            .build(resolver.as_ref())
            .expect("seed inserts"),
    );
    batch.scopes([scope]);
    handler
        .db()
        .execute_as(Actor::System, "app", &batch.build())
        .await
        .expect("seed rows");
}

/// Exactly 256 KiB is accepted: the retained-query budget is inclusive.
#[tokio::test]
async fn a_cursor_query_at_the_256_kib_boundary_is_accepted() {
    let handler = ShamirDbHandler::new(database().await);
    let (resolver, scope) = main_scope(handler.db()).await;
    let (query, literal) = cursor_query_sized_to(&resolver, 256 * 1024);
    seed_two_rows(&handler, &resolver, scope.clone(), literal).await;
    let conn = ConnectionServices::without_push(0);
    let incarnation: [u8; 16] = scope.incarnation.try_into().expect("16 bytes");
    let request = create_cursor("app", query, 1, "main", incarnation);
    let response = send(&handler, &session(1, true), &conn, request).await;
    match response {
        DbResponse::CursorPage { has_more, .. } => {
            assert!(
                has_more,
                "two rows at page_len 1 must register a cursor with more to fetch"
            );
        }
        other => panic!("expected a CursorPage, got {other:?}"),
    }
}

/// One byte past the 256 KiB retained-query budget is refused.
#[tokio::test]
async fn a_cursor_query_one_byte_past_the_256_kib_boundary_is_refused() {
    let handler = ShamirDbHandler::new(database().await);
    let (resolver, scope) = main_scope(handler.db()).await;
    let conn = ConnectionServices::without_push(0);
    let (query, _literal) = cursor_query_sized_to(&resolver, 256 * 1024 + 1);
    let incarnation: [u8; 16] = scope.incarnation.try_into().expect("16 bytes");
    let request = create_cursor("app", query, 1, "main", incarnation);
    assert_fault(
        send(&handler, &session(1, true), &conn, request).await,
        WireFaultCode::Validation,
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
