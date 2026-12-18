//! Oracle set 3 (brief 464) — nested and TxBatch subscribe markers are
//! never live handles: a subscribe inside a sub-batch body and a
//! subscribe executed inside an interactive transaction (`TxBatch`)
//! reserve no slot, spawn no bridge and carry no subscription id.

use std::time::Duration;

use shamir_collections::TMap;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::engine::table::InternerReadView;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::Subscribe;
use shamir_query_builder::batch::Batch;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::QueryResult;
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::write::DVal;

use crate::db_handler::handler::ShamirDbHandler;
use crate::db_handler::subscribe_handler::{
    activate_subscriptions, ActivationRequest, CohortSelector,
};
use crate::db_handler::tests::handlers::subscribe_handler_tests::sub_db_with_cap;
use crate::engine::subscriptions::core::payload::dval_from_query_value;
use crate::subscriptions::SubscriptionRegistry;

use super::projected_reply_walk::remap_slots;

fn admin_session(seed: u8) -> Session {
    Session::new(
        [seed; 16],
        "admin".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

fn response_with_results(entries: Vec<(&str, Option<QueryResultValue>)>) -> BatchResponse {
    let mut results: TMap<String, QueryResult> = Default::default();
    for (alias, value) in entries {
        results.insert(
            alias.to_string(),
            QueryResult {
                value,
                ..Default::default()
            },
        );
    }
    BatchResponse {
        id: 1,
        results: remap_slots(results),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 5,
        transaction: None,
        interner_delta: Default::default(),
    }
}

/// The engine's subscribe grant marker WITHOUT a subscription id: a literal
/// `Call(DVal::Map)` whose keys are repo-intered field ids (the production
/// marker shape).
async fn marker_without_sub(db: &ShamirDb) -> QueryResultValue {
    let interner = repo_interview(db).await;
    let mut map = shamir_collections::new_map();
    for (name, value) in [
        ("subscription_grant", QueryValue::Bool(true)),
        ("sources_count", QueryValue::Int(1)),
    ] {
        let key = interner.get_ind(name).expect("marker field interned");
        let field = FieldId::new(key.id()).expect("nonzero field id");
        map.insert(field, dval_from_query_value(&value, Some(&interner)));
    }
    QueryResultValue::Call(DVal::Map(map))
}

/// The interner read view of the fixture's `main` repo (the same public
/// fixture path `repo_scope` in `super::super` uses).
async fn repo_interview(db: &ShamirDb) -> std::sync::Arc<InternerReadView> {
    db.get_table_interner_read_view("test_db", "main", "users")
        .await
        .expect("interner")
}

#[tokio::test]
async fn nested_sub_batch_subscribe_is_a_marker_never_a_live_handle() {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let mut batch = Batch::new();
    let mut inner = Batch::new();
    inner.subscribe("inner_s", Subscribe::table("users").build());
    batch.sub_batch_no_bind("nested", inner.build());
    let request = batch.build();
    let marker = marker_without_sub(&db).await;
    let mut response = response_with_results(vec![("nested", Some(marker))]);
    let activation = activate_subscriptions(
        ActivationRequest {
            conn: &conn,
            db: &db,
            db_name: "test_db",
            batch: &request,
            actor: shamir_db::access::Actor::System,
            codec: BodyCodec::Numeric,
            selector: CohortSelector::DEFAULT,
        },
        &mut response,
    )
    .await;
    assert!(
        !activation.failed(),
        "a nested subscribe to an existing table does not deny the request"
    );
    assert!(
        activation.grants().is_empty(),
        "a nested subscribe marker produces no grant leaf"
    );
    assert_eq!(
        registry.count(),
        0,
        "a nested subscribe marker reserves no slot and spawns no bridge"
    );
    let value = response.results[&OpSlot(0)]
        .value
        .as_ref()
        .expect("value present");
    let QueryResultValue::Call(DVal::Map(map)) = value else {
        panic!("the alias value stays the marker map");
    };
    let sub_id = repo_interview(&db)
        .await
        .get_ind("sub")
        .and_then(|key| FieldId::new(key.id()));
    let marker_id = repo_interview(&db)
        .await
        .get_ind("subscription_grant")
        .and_then(|key| FieldId::new(key.id()));
    assert!(
        sub_id.is_none() || map.get(&sub_id.unwrap()).is_none(),
        "no live subscription id is injected into a nested alias"
    );
    assert!(
        map.contains_key(&marker_id.unwrap()),
        "the nested alias keeps the subscribe marker map"
    );
}

fn on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(
                    async move { tokio::time::timeout(Duration::from_secs(30), body()).await },
                )
                .expect("test exceeded 30-second timeout")
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[test]
fn tx_batch_subscribe_is_a_marker_never_a_live_handle() {
    on_big_stack(|| async { tx_batch_subscribe_body().await });
}

async fn tx_batch_subscribe_body() {
    let session = admin_session(32);
    let (db, registry, _conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let handler = ShamirDbHandler::new(db.clone());
    let DbResponse::TxOpened { tx_handle, .. } = handler
        .tx_begin(
            &session,
            CURRENT_QUERY_LANG_VERSION,
            "test_db",
            "main",
            None,
        )
        .await
    else {
        panic!("the transaction opens");
    };
    let mut batch = Batch::new();
    batch.subscribe("s", Subscribe::table("users").build());
    let response = handler
        .tx_execute(
            &session,
            CURRENT_QUERY_LANG_VERSION,
            "test_db",
            tx_handle,
            batch.build(),
        )
        .await;
    let DbResponse::TxBatch { response } = response else {
        panic!("the tx execute replies with the TxBatch shape");
    };
    let value = response.results[&OpSlot(0)]
        .value
        .as_ref()
        .expect("grant marker value");
    let QueryResultValue::Call(DVal::Map(map)) = value else {
        panic!("the engine produced the subscribe grant marker");
    };
    let interner = repo_interview(&db).await;
    let fid = |name: &str| {
        FieldId::new(interner.get_ind(name).expect("marker field interned").id())
            .expect("nonzero field id")
    };
    assert_eq!(
        map.get(&fid("subscription_grant")),
        Some(&DVal::Bool(true)),
        "the marker is present"
    );
    assert_eq!(map.get(&fid("sources_count")), Some(&DVal::Int(1)));
    assert!(
        map.get(&fid("sub")).is_none(),
        "a TxBatch marker never carries a live handle"
    );
    assert_eq!(
        registry.count(),
        0,
        "a subscribe inside a TxBatch reserves no slot"
    );
}
