//! Lane 4 (report 451) — full-request ack tests: the numeric cohort handoff,
//! the numeric-only typed grant bytes, the oversize-ack reservation
//! cleanup, and the independent mixed write + unsubscribe outcome.

use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;

use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::QueryResult;
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource};
use shamir_query_types::subscription_wire::{CheckedGrant, ExpectedGrant};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::TableRef;

use crate::byte_budget::run_with_guard_slot;
use crate::db_handler::config::QueryLimitsCap;
use crate::engine::subscriptions::core::payload::dval_from_query_value;
use shamir_collections::TMap;
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;

use crate::db_handler::subscribe_handler::{
    activate_subscriptions, with_projected_reply_slot, ActivationRequest, CohortSelector,
};
use crate::db_handler::tests::handlers::subscribe_handler_tests::{hex_bytes, sub_db_with_cap};
use crate::subscriptions::SubscriptionRegistry;

// Legacy named-grant bytes; kept only as a negative marker the emitted
// reply must never carry.
const LEGACY_GRANTED_HEX: &str =
    "83b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401a373756201";

use super::subscription_oracles::projected_reply_walk as walk;
use super::subscription_oracles::projected_reply_walk::remap_slots;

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

fn subscribe_batch() -> BatchRequest {
    let mut batch = shamir_query_builder::batch::Batch::new();
    batch.subscribe(
        "s",
        shamir_query_builder::batch::subscribe::Subscribe::table("users").build(),
    );
    batch.build()
}

fn subscribe_op() -> SubscribeOp {
    SubscribeOp {
        subscribe: vec![SubscriptionSource {
            table: TableRef {
                repo: "main".into(),
                table: "users".into(),
            },
            filter: None,
            events: Default::default(),
        }],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    }
}

fn batch_with_ops(ops: Vec<(&str, BatchOp)>) -> BatchRequest {
    let mut queries: TMap<String, shamir_query_types::batch::QueryEntry> = Default::default();
    for (alias, op) in ops {
        queries.insert(
            alias.to_string(),
            shamir_query_types::batch::QueryEntry {
                op,
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
    }
    BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries: remap_slots(queries),
        return_all: true,
        return_only: None,
        limits: shamir_query_types::batch::BatchLimits::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    }
}

fn legacy_granted_value(sub_id: i64) -> QueryValue {
    let mut map = new_map();
    map.insert("subscription_grant".to_string(), QueryValue::Bool(true));
    map.insert("sources_count".to_string(), QueryValue::Int(1));
    map.insert("sub".to_string(), QueryValue::Int(sub_id));
    QueryValue::Map(map)
}

fn response_with_results(entries: Vec<(&str, Option<QueryValue>)>) -> BatchResponse {
    let mut results: TMap<String, QueryResult> = Default::default();
    for (alias, value) in entries {
        results.insert(
            alias.to_string(),
            QueryResult {
                value: value.map(|v| QueryResultValue::Call(dval_from_query_value(&v, None))),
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

/// Grant one live subscription through the numeric path and keep it active.
async fn grant_first_subscription(db: &Arc<ShamirDb>, conn: &ConnectionServices) {
    let batch = batch_with_ops(vec![("s", BatchOp::Subscribe(subscribe_op()))]);
    let mut response = response_with_results(vec![("s", Some(legacy_granted_value(1)))]);
    let mut activation = activate_subscriptions(
        ActivationRequest {
            conn,
            db,
            db_name: "test_db",
            batch: &batch,
            actor: shamir_db::access::Actor::System,
            codec: BodyCodec::Numeric,
            selector: CohortSelector::DEFAULT,
        },
        &mut response,
    )
    .await;
    assert!(!activation.failed());
    activation.release_ok();
}

#[tokio::test]
async fn numeric_cohort_request_emits_the_projected_reply_and_keeps_the_slot() {
    let session = admin_session(7);
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let handler = crate::db_handler::handler::ShamirDbHandler::new(db.clone());
    let ctx =
        crate::db_handler::execute::ExecuteCtx::new(&session, &conn, None, BodyCodec::Numeric)
            .with_cohort(CohortSelector::opted_in());
    let legacy = hex_bytes(LEGACY_GRANTED_HEX);
    run_with_guard_slot(with_projected_reply_slot(|| async {
        let response = handler
            .execute_with_rid(
                &ctx,
                CURRENT_QUERY_LANG_VERSION,
                "test_db",
                subscribe_batch(),
            )
            .await;
        assert!(
            matches!(response, DbResponse::Batch { .. }),
            "subscribe grants"
        );
        let projected =
            crate::db_handler::subscribe_handler::take_projected_reply(BodyCodec::Numeric)
                .expect("the numeric cohort request hands off the measured projected bytes");
        // FULL-EXTENT ORACLE (task #2262): the emitted reply is ONE complete
        // numeric DbResponse::Batch envelope (variant 3, field 0), consumed
        // to its end, carrying the typed subscribe grant at the alias slot —
        // never a bare batch and never the legacy named grant bytes (a legacy
        // marker map cannot decode as the typed union through the SW1
        // contextual reader).
        assert_eq!(
            walk::value_len(&projected),
            Ok(projected.len()),
            "the emitted reply is exactly one complete value (no bytes remain)"
        );
        let body = walk::projected_envelope_body(&projected)
            .expect("the emitted reply is the numeric DbResponse::Batch envelope");
        let results = walk::results_field(body).expect("the batch body carries the results map");
        let slot = walk::value_slot(walk::alias_result(results, "s").expect("the granted alias"))
            .expect("the granted alias has a typed value slot");
        let checked = walk::read_slot("s", slot, ExpectedGrant::Subscribe { sources_count: 1 })
            .expect("the emitted reply carries the typed grant union at the alias slot");
        let CheckedGrant::Subscribe(grant) = checked else {
            panic!("the granted slot decodes to a subscribe grant");
        };
        assert!(
            grant.sub.is_some(),
            "the wire slot carries the real registered id"
        );
        assert!(
            !projected.windows(legacy.len()).any(|w| w == legacy),
            "the emitted reply never carries the legacy named grant bytes"
        );
        assert!(
            crate::db_handler::subscribe_handler::take_projected_reply(BodyCodec::Named).is_none(),
            "the handoff is one-shot and codec-checked"
        );
    }))
    .await;
    assert_eq!(registry.count(), 1, "the granted stream stays registered");
}

#[tokio::test]
async fn default_selector_numeric_request_emits_typed_grant_bytes() {
    let session = admin_session(8);
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let handler = crate::db_handler::handler::ShamirDbHandler::new(db.clone());
    let ctx =
        crate::db_handler::execute::ExecuteCtx::new(&session, &conn, None, BodyCodec::Numeric)
            .with_cohort(CohortSelector::opted_in());
    let legacy = hex_bytes(LEGACY_GRANTED_HEX);
    run_with_guard_slot(with_projected_reply_slot(|| async {
        let response = handler
            .execute_with_rid(
                &ctx,
                CURRENT_QUERY_LANG_VERSION,
                "test_db",
                subscribe_batch(),
            )
            .await;
        assert!(matches!(response, DbResponse::Batch { .. }));
        assert!(
            crate::db_handler::subscribe_handler::take_projected_reply(BodyCodec::Numeric)
                .is_some(),
            "the numeric ack hands off the measured projected bytes once"
        );
        let stashed = crate::byte_budget::take_stashed_serialized_response(BodyCodec::Numeric)
            .expect("the numeric reply is stashed as measured");
        assert!(
            !stashed.windows(legacy.len()).any(|w| w == legacy),
            "a numeric request never embeds the legacy named grant bytes"
        );
        let body = walk::projected_envelope_body(&stashed)
            .expect("the stashed reply is the numeric DB batch envelope");
        let results = walk::results_field(body).expect("the batch body carries results");
        let slot = walk::value_slot(walk::alias_result(results, "s").expect("the granted alias"))
            .expect("the granted alias carries a value");
        let checked = walk::read_slot("s", slot, ExpectedGrant::Subscribe { sources_count: 1 })
            .expect("the stashed reply carries the typed grant");
        assert!(matches!(checked, CheckedGrant::Subscribe(_)));
    }))
    .await;
    assert_eq!(registry.count(), 1);
}

#[tokio::test]
async fn oversize_ack_removes_all_reservations_and_emits_no_bytes() {
    let session = admin_session(9);
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let handler = crate::db_handler::handler::ShamirDbHandler::new(db.clone()).with_query_limits(
        QueryLimitsCap {
            max_result_size_bytes: 16,
            ..QueryLimitsCap::UNLIMITED
        },
    );
    let ctx =
        crate::db_handler::execute::ExecuteCtx::new(&session, &conn, None, BodyCodec::Numeric)
            .with_cohort(CohortSelector::opted_in());
    run_with_guard_slot(with_projected_reply_slot(|| async {
        let response = handler
            .execute_with_rid(
                &ctx,
                CURRENT_QUERY_LANG_VERSION,
                "test_db",
                subscribe_batch(),
            )
            .await;
        assert!(
            matches!(&response, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::InvalidRequest),
            "the oversize ack is refused at the limit (+1 byte is over it)"
        );
        assert!(
            crate::db_handler::subscribe_handler::take_projected_reply(BodyCodec::Numeric)
                .is_none(),
            "the rejected payload is never stashed for emission"
        );
    }))
    .await;
    assert_eq!(
        registry.count(),
        0,
        "the oversize refusal removes ALL of this request's reservations"
    );
}

#[tokio::test]
async fn mixed_write_and_unsubscribe_keeps_the_independent_write_outcome() {
    let session = admin_session(10);
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    grant_first_subscription(&db, &conn).await;
    assert_eq!(registry.count(), 1);
    let handler = crate::db_handler::handler::ShamirDbHandler::new(db.clone());
    let mut batch = shamir_query_builder::batch::Batch::new();
    let dict = seed_dict();
    batch
        .try_insert(
            "i1",
            shamir_query_builder::write::insert("users")
                .row(shamir_query_builder::doc! { "_id" => "k1" }),
            &dict,
        )
        .expect("insert registers");
    batch.unsubscribe("u", 1);
    let ctx = crate::db_handler::execute::ExecuteCtx::new(&session, &conn, None, BodyCodec::Named);
    let response = handler
        .execute_with_rid(&ctx, CURRENT_QUERY_LANG_VERSION, "test_db", batch.build())
        .await;
    let DbResponse::Batch { response } = response else {
        panic!("mixed write + unsubscribe batch must succeed");
    };
    assert!(
        response.results[&OpSlot(0)].receipt.is_some(),
        "the independent write outcome survives the unsubscribe cleanup"
    );
    assert_eq!(registry.count(), 0, "the executed unsubscribe deactivates");
}

fn seed_dict() -> LocalFieldDictionary {
    let mut dict = LocalFieldDictionary::new();
    for (i, field) in ["id", "v", "name", "_id", "n", "payload", "note", "tag"]
        .iter()
        .enumerate()
    {
        dict.touch(field, FieldId::new(i as u64 + 1).expect("nonzero field id"))
            .expect("dictionary touch");
    }
    dict
}
