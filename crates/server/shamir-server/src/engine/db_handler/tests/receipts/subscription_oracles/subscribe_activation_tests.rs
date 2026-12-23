//! Handler-level activation path: the server validates and activates
//! `Subscribe` ops around the engine's refusal, and echoes the unsubscribe
//! grant. Every request goes through `RequestHandler::handle`.

use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_query_builder::batch::subscribe::Subscribe;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::val::lit;
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot, ScopeTable};
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource};
use shamir_query_types::subscription_wire::SubscriptionResultValue;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::TableRef;

use crate::db_handler::tests::handlers::scope_helpers::repo_scope_and_dict;
use crate::db_handler::tests::handlers::subscribe_handler_tests::sub_db_with_cap;
use crate::db_handler::ShamirDbHandler;
use crate::subscriptions::SubscriptionRegistry;

fn admin_session() -> Session {
    Session::new(
        [7; 16],
        "admin".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

struct Fixture {
    registry: Arc<SubscriptionRegistry>,
    conn: ConnectionServices,
    session: Session,
    handler: ShamirDbHandler,
    scope: ScopeTable,
}

async fn fixture() -> Fixture {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let (_dict, scope) = repo_scope_and_dict(&db, "test_db", "main", &[]).await;
    let handler = ShamirDbHandler::new(Arc::clone(&db));
    Fixture {
        registry,
        conn,
        session: admin_session(),
        handler,
        scope,
    }
}

async fn execute_through_handler(
    handler: &ShamirDbHandler,
    session: &Session,
    conn: &ConnectionServices,
    batch: BatchRequest,
) -> DbResponse {
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "test_db".into(),
        batch,
    };
    let encoded = wire_encode(&request).expect("encode request");
    let bytes = handler
        .handle(session, &encoded, conn)
        .await
        .expect("handle request");
    let mut response: DbResponse = wire_decode(&bytes).expect("decode response");
    if let DbResponse::Batch {
        response: batch_response,
    } = &mut response
    {
        for result in batch_response.results.values_mut() {
            if result.value.is_some() {
                result
                    .resolve_value(QueryResultValueKind::Grant)
                    .expect("slot value is a typed grant");
            }
        }
    }
    response
}

#[tokio::test]
async fn subscribe_through_handler_activates_and_projects_the_typed_grant() {
    let Fixture {
        registry,
        conn,
        session,
        handler,
        scope,
    } = fixture().await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope]);
    batch.subscribe(
        "s",
        Subscribe::table(TableRef::with_repo("main", "users")).build(),
    );
    let response = execute_through_handler(&handler, &session, &conn, batch.build()).await;
    let DbResponse::Batch { response } = response else {
        panic!("expected a Batch reply with the typed grant, got {response:?}");
    };
    let value = response.results[&OpSlot(0)]
        .value
        .as_ref()
        .expect("subscribe result has a value slot");
    let QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant)) = value else {
        panic!("subscribe slot is not a typed subscribe grant: {value:?}");
    };
    assert!(grant.subscription_grant);
    assert_eq!(grant.sources_count, 1);
    assert!(
        grant.sub.is_some(),
        "a granted subscription carries the assigned id"
    );
    assert_eq!(registry.count(), 1, "one subscription is active");
}

#[tokio::test]
async fn subscribe_with_unsupported_filter_operator_is_refused_through_handler() {
    let Fixture {
        registry,
        conn,
        session,
        handler,
        scope,
    } = fixture().await;
    let op = SubscribeOp {
        incarnations: false,
        subscribe: vec![SubscriptionSource {
            table: TableRef::with_repo("main", "users"),
            filter: Some(Filter::Like {
                field: FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(7).expect("nonzero field id")]).expect("id path"),
                ),
                pattern: "a%".into(),
            }),
            events: Default::default(),
        }],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    };
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope]);
    batch.subscribe("s", op);
    let response = execute_through_handler(&handler, &session, &conn, batch.build()).await;
    assert!(
        matches!(
            &response,
            DbResponse::Error { fault } if fault.code == WireFaultCode::UnsupportedOperation
        ),
        "the unsupported filter operator refuses the whole request, got {response:?}"
    );
    assert_eq!(registry.count(), 0, "no subscription may be reserved");
}

#[tokio::test]
async fn subscribe_with_a_reserved_absent_field_id_is_refused_through_handler() {
    let Fixture {
        registry,
        conn,
        session,
        handler,
        scope,
    } = fixture().await;
    let absent = IdPath::new(vec![FieldId::new(u64::MAX).expect("nonzero")]).expect("id path");
    let op = SubscribeOp {
        incarnations: false,
        subscribe: vec![SubscriptionSource {
            table: TableRef::with_repo("main", "users"),
            filter: Some(Filter::Ne {
                field: FieldTarget::Source(absent),
                value: lit("paid"),
            }),
            events: Default::default(),
        }],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    };
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope]);
    batch.subscribe("s", op);
    let response = execute_through_handler(&handler, &session, &conn, batch.build()).await;
    assert!(
        matches!(
            &response,
            DbResponse::Error { fault } if fault.code == WireFaultCode::UnknownFieldId
        ),
        "a reserved absent id refuses the whole request, got {response:?}"
    );
    assert_eq!(registry.count(), 0, "no subscription may be reserved");
}

#[tokio::test]
async fn subscribe_to_unknown_table_is_refused_through_handler() {
    let Fixture {
        registry,
        conn,
        session,
        handler,
        scope,
    } = fixture().await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope]);
    batch.subscribe(
        "s",
        Subscribe::table(TableRef::with_repo("main", "missing")).build(),
    );
    let response = execute_through_handler(&handler, &session, &conn, batch.build()).await;
    assert!(
        matches!(
            &response,
            DbResponse::Error { fault } if fault.code == WireFaultCode::UnknownTable
        ),
        "the unknown table refuses the whole request, got {response:?}"
    );
    assert_eq!(registry.count(), 0, "no subscription may be reserved");
}

#[tokio::test]
async fn subscribe_in_a_missing_database_is_refused_as_unknown_db() {
    let Fixture {
        conn,
        session,
        handler,
        ..
    } = fixture().await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.subscribe("s", Subscribe::table("users").build());
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "missing_db".into(),
        batch: batch.build(),
    };
    let encoded = wire_encode(&request).expect("encode request");
    let bytes = handler
        .handle(&session, &encoded, &conn)
        .await
        .expect("handle request");
    let response: DbResponse = wire_decode(&bytes).expect("decode response");
    assert!(
        matches!(&response, DbResponse::Error { fault } if fault.code == WireFaultCode::UnknownDb),
        "got {response:?}"
    );
}

#[tokio::test]
async fn unsubscribe_unknown_id_echoes_the_grant_through_handler() {
    let Fixture {
        registry,
        conn,
        session,
        handler,
        scope,
    } = fixture().await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope]);
    batch.unsubscribe("u", 42);
    let response = execute_through_handler(&handler, &session, &conn, batch.build()).await;
    let DbResponse::Batch { response } = response else {
        panic!("expected a Batch reply for an unknown unsubscribe id, got {response:?}");
    };
    let value = response.results[&OpSlot(0)]
        .value
        .as_ref()
        .expect("unsubscribe result has a value slot");
    let QueryResultValue::Grant(SubscriptionResultValue::Unsubscribe(grant)) = value else {
        panic!("unsubscribe slot is not a typed unsubscribe grant: {value:?}");
    };
    assert!(grant.unsubscribe_grant);
    assert_eq!(grant.sub_id, 42, "the original unsigned id is echoed");
    assert_eq!(registry.count(), 0, "an unknown id removes nothing");
}

#[tokio::test]
async fn nested_in_batch_subscribe_is_refused_through_handler() {
    let Fixture {
        registry,
        conn,
        session,
        handler,
        scope,
    } = fixture().await;
    let mut inner = Batch::new();
    inner.subscribe(
        "inner_s",
        Subscribe::table(TableRef::with_repo("main", "users")).build(),
    );
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope]);
    batch.sub_batch_no_bind("nested", inner.build());
    let response = execute_through_handler(&handler, &session, &conn, batch.build()).await;
    assert!(
        matches!(
            &response,
            DbResponse::Error { fault } if fault.code == WireFaultCode::UnsupportedOperation
        ),
        "the nested in-batch subscribe refuses the whole request, got {response:?}"
    );
    assert_eq!(registry.count(), 0, "no subscription may be reserved");
}

#[tokio::test]
async fn nested_in_for_each_subscribe_is_refused_through_handler() {
    let Fixture {
        registry,
        conn,
        session,
        handler,
        scope,
    } = fixture().await;
    let mut inner = Batch::new();
    inner.subscribe(
        "inner_s",
        Subscribe::table(TableRef::with_repo("main", "users")).build(),
    );
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope]);
    batch.for_each("loop", vec![lit(1)], 0, inner.build());
    let response = execute_through_handler(&handler, &session, &conn, batch.build()).await;
    assert!(
        matches!(
            &response,
            DbResponse::Error { fault } if fault.code == WireFaultCode::UnsupportedOperation
        ),
        "the nested in-for-each subscribe refuses the whole request, got {response:?}"
    );
    assert_eq!(registry.count(), 0, "no subscription may be reserved");
}

#[tokio::test]
async fn top_level_subscribe_with_nested_sibling_is_refused_whole_request() {
    let Fixture {
        registry,
        conn,
        session,
        handler,
        scope,
    } = fixture().await;
    let mut inner = Batch::new();
    inner.subscribe(
        "inner_s",
        Subscribe::table(TableRef::with_repo("main", "users")).build(),
    );
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope]);
    batch.subscribe(
        "top",
        Subscribe::table(TableRef::with_repo("main", "users")).build(),
    );
    batch.sub_batch_no_bind("nested", inner.build());
    let response = execute_through_handler(&handler, &session, &conn, batch.build()).await;
    assert!(
        matches!(
            &response,
            DbResponse::Error { fault } if fault.code == WireFaultCode::UnsupportedOperation
        ),
        "a nested subscribe refuses the whole request including the top-level subscribe, got \
         {response:?}"
    );
    assert_eq!(
        registry.count(),
        0,
        "no top-level bridge or grant may be reserved"
    );
}
