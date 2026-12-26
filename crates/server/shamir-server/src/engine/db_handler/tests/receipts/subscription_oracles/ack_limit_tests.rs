//! Oracle set 1 (brief 464) — the subscription ack at EXACTLY the measured
//! reply limit and one byte over, deterministically: the reply is encoded
//! with a FIXED `execution_time_us`, so the projected length `L` is
//! computed once with the same functions the production path uses
//! (`encode_activation_reply`) and `finalize_reply` is driven directly.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_collections::TMap;
use shamir_connect::server::conn_services::{ConnectionServices, PushRejected, PushSink};
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::Subscribe;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::QueryResult;
use shamir_query_types::wire::DbResponse;

use crate::byte_budget::{
    run_with_guard_slot, take_stashed_guard, take_stashed_serialized_response, ByteBudget,
};
use crate::db_handler::subscribe_handler::{
    activate_subscriptions, encode_activation_reply, finalize_reply, with_projected_reply_slot,
    ActivationRequest,
};
use crate::db_handler::tests::handlers::scope_helpers::repo_scope_and_dict;
use crate::db_handler::tests::handlers::subscribe_handler_tests::sub_db_with_cap;
use crate::engine::subscriptions::core::payload::dval_from_query_value;

use super::projected_reply_walk::remap_slots;
use crate::subscriptions::SubscriptionRegistry;

struct RecordingPush {
    frames: Mutex<Vec<Vec<u8>>>,
    pushed: tokio::sync::Notify,
}

impl RecordingPush {
    fn new() -> Self {
        Self {
            frames: Mutex::new(Vec::new()),
            pushed: tokio::sync::Notify::new(),
        }
    }
}

impl PushSink for RecordingPush {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        self.frames.lock().expect("push mutex").push(frame);
        self.pushed.notify_one();
        Ok(())
    }
}

async fn sub_db_with_push(
    sink: Arc<dyn PushSink>,
) -> (Arc<ShamirDb>, Arc<SubscriptionRegistry>, ConnectionServices) {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", repo_config).await.expect("add_repo");
    let registry = Arc::new(SubscriptionRegistry::new());
    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(sink),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    (db, registry, conn)
}

fn subscribe_batch() -> BatchRequest {
    let mut batch = Batch::new();
    batch.subscribe("s", Subscribe::table("users").build());
    batch.build()
}

fn granted_marker(sub_id: i64) -> QueryValue {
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

/// Activation with the reply fully determined before `finalize_reply` runs:
/// the response carries a FIXED `execution_time_us`, so the measured
/// length `L` is stable across runs.
async fn hold_granted_activation(
    db: &Arc<ShamirDb>,
    conn: &ConnectionServices,
) -> (
    DbResponse,
    crate::db_handler::subscribe_handler::SubscriptionActivation,
    Vec<u8>,
) {
    let batch = subscribe_batch();
    let mut response = response_with_results(vec![("s", Some(granted_marker(1)))]);
    let activation = activate_subscriptions(
        ActivationRequest {
            conn,
            db,
            db_name: "test_db",
            batch: &batch,
            actor: Actor::System,
            policy: ExecPolicy::EMBEDDED,
            liveness: None,
        },
        &mut response,
    )
    .await;
    assert!(!activation.failed(), "the granted subscribe activates");
    let final_response = DbResponse::Batch { response };
    let (encoded, projected) = encode_activation_reply(&final_response, Some(&activation));
    assert!(projected, "the Numeric acknowledgement uses typed grants");
    (final_response, activation, encoded.expect("encode reply"))
}

#[tokio::test]
async fn ack_at_the_exact_measured_limit_is_accepted_gate_released_slot_stays() {
    let sink = Arc::new(RecordingPush::new());
    let (db, registry, conn) = sub_db_with_push(sink.clone()).await;
    let (dict, scope) = repo_scope_and_dict(&db, "test_db", "main", &["_id"]).await;
    let (final_response, mut activation, encoded) = hold_granted_activation(&db, &conn).await;
    let limit = encoded.len();
    run_with_guard_slot(with_projected_reply_slot(|| async {
        let refusal = finalize_reply(&final_response, Some(&mut activation), false, limit, None);
        assert!(
            refusal.is_none(),
            "a cap exactly equal to the measured length accepts the ack"
        );
        let stashed =
            take_stashed_serialized_response().expect("the accepted ack is stashed for the writer");
        assert_eq!(
            stashed, encoded,
            "the stashed bytes are exactly the measured reply"
        );
    }))
    .await;
    assert_eq!(
        registry.count(),
        1,
        "an accepted ack keeps the slot registered"
    );
    let mut pushed = Box::pin(sink.pushed.notified());
    pushed.as_mut().enable();
    let mut write = Batch::new();
    write.scopes([scope]);
    write
        .try_insert("i", insert("users").row(doc! { "_id" => "k1" }), &dict)
        .expect("matching write registers");
    db.execute_as(Actor::System, "test_db", &write.build())
        .await
        .expect("matching write");
    tokio::time::timeout(Duration::from_secs(10), &mut pushed)
        .await
        .expect("the released gate lets the live subscription push");
    assert!(
        !sink.frames.lock().expect("push mutex").is_empty(),
        "the gate was released (release_ok), so pushes are legal again"
    );
}

#[tokio::test]
async fn ack_one_byte_over_the_measured_limit_refuses_and_cleans_every_reservation() {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let (final_response, mut activation, encoded) = hold_granted_activation(&db, &conn).await;
    assert_eq!(
        registry.count(),
        1,
        "the reservation exists before the size check"
    );
    let limit = encoded.len() - 1;
    run_with_guard_slot(with_projected_reply_slot(|| async {
        let refusal = finalize_reply(&final_response, Some(&mut activation), false, limit, None);
        let Some(DbResponse::Error { fault }) = refusal else {
            panic!("a cap one byte below the measured length refuses the ack");
        };
        let (code, _) = crate::db_handler::db_fault_parts(&fault);
        assert_eq!(code, "result_too_large");
        assert!(
            take_stashed_serialized_response().is_none(),
            "the rejected payload is never stashed for emission"
        );
        assert!(
            crate::db_handler::subscribe_handler::take_projected_reply().is_none(),
            "nothing is handed off to the reply assembly"
        );
    }))
    .await;
    assert_eq!(
        registry.count(),
        0,
        "the refusal removes ALL of this request's reservations"
    );
}

/// CR #2617 — with the budget active, an activation ack whose encoded reply
/// is ONE BYTE beyond its session's share refuses `server_busy` (not a size
/// refusal): no guard, no serialized reply, no projected handoff is left
/// behind, and the abort removes the subscription registration — no stale
/// grant survives.
#[tokio::test]
async fn ack_one_byte_beyond_the_share_refuses_server_busy_and_cleans_up() {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let (final_response, mut activation, encoded) = hold_granted_activation(&db, &conn).await;
    assert_eq!(registry.count(), 1);

    // Share = cap / 2 = `total - 1`: the estimate fills the session's
    // share exactly, so the reply's one growth byte is one byte beyond it.
    let budget = ByteBudget::new(Some(encoded.len() * 2 - 2));
    let sid = [0x2A; 32];
    let guard = budget.acquire_for_session(sid, encoded.len() - 1).await;
    assert_eq!(
        budget.used(),
        encoded.len() - 1,
        "the estimate is charged before finalization"
    );

    run_with_guard_slot(with_projected_reply_slot(|| async {
        let refusal = finalize_reply(
            &final_response,
            Some(&mut activation),
            false,
            usize::MAX,
            Some(guard),
        );
        let Some(DbResponse::Error { fault }) = refusal else {
            panic!("one byte beyond the share must refuse, got {refusal:?}");
        };
        let (code, _) = crate::db_handler::db_fault_parts(&fault);
        assert_eq!(code, "server_busy");
        assert!(
            take_stashed_serialized_response().is_none(),
            "the refused reply is never stashed"
        );
        assert!(
            crate::db_handler::subscribe_handler::take_projected_reply().is_none(),
            "nothing is handed off to the reply assembly"
        );
        assert!(
            take_stashed_guard().is_none(),
            "a refused finalization leaves no writer guard"
        );
    }))
    .await;

    assert_eq!(
        registry.count(),
        0,
        "the abort removes the registration: no stale grant survives"
    );
    // The refusal dropped the moved estimate guard: nothing is charged.
    assert_eq!(budget.used(), 0);
}
