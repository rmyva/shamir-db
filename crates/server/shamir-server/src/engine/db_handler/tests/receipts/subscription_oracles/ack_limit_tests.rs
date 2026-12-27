//! Oracle set 1 (brief 464) — the subscription ack at EXACTLY the measured
//! reply limit and one byte over, deterministically: the reply is encoded
//! with a FIXED `execution_time_us`, so the projected length `L` is
//! computed once with the same functions the production path uses
//! (`encode_activation_reply`) and `finalize_reply` is driven directly.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmp_serde::from_slice as rmp_from_slice;
use shamir_collections::TMap;
use shamir_connect::server::conn_services::{
    ConnectionServices, PreparedPush, PushRejected, PushSink,
};
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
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
use shamir_query_types::subscription_wire::{
    ExpectedGrant, SubscribeGrant, SubscriptionResultValue,
};
use shamir_query_types::wire::DbResponse;

use crate::byte_budget::{
    run_with_guard_slot, take_stashed_guard, take_stashed_serialized_response, ByteBudget,
    ByteBudgetGuard,
};
use crate::db_handler::subscribe_handler::{
    activate_subscriptions, encode_activation_reply, finalize_reply, with_projected_reply_slot,
    ActivationRequest,
};
use crate::db_handler::tests::handlers::scope_helpers::repo_scope_and_dict;
use crate::db_handler::tests::handlers::subscribe_handler_tests::sub_db_with_cap;
use crate::engine::subscriptions::core::payload::dval_from_query_value;

use super::projected_reply_walk::remap_slots;
use super::projected_reply_walk::{
    projected_envelope_body, raw_map_entries, read_slot, results_field, slot_result, value_len,
    value_slot,
};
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
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        let frames = &self.frames;
        let pushed = &self.pushed;
        let mut retained = Some(frame);
        Ok(Box::new(move || {
            let frame = retained.take().ok_or(PushRejected)?;
            frames.lock().expect("push mutex").push(frame);
            pushed.notify_one();
            Ok(())
        }))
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

/// Typed placeholder grant: `activate_subscriptions` substitutes the REAL
/// registered id into this slot's value during projection (mirrors
/// `grant_reply_oracle_tests::grant_placeholder`).
fn granted_placeholder() -> QueryResultValue {
    QueryResultValue::Grant(SubscriptionResultValue::Subscribe(SubscribeGrant::granted(
        0, 0,
    )))
}

fn response_with_grant(entries: Vec<(&str, Option<QueryResultValue>)>) -> BatchResponse {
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
    let mut response = response_with_grant(vec![("s", Some(granted_placeholder()))]);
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
    let expected_sub = activation
        .grants()
        .iter()
        .find_map(|(_, grant)| match grant {
            SubscriptionResultValue::Subscribe(grant) => grant.sub,
            _ => None,
        })
        .expect("one granted subscribe");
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
        // TYPED GRANT ORACLE: the stashed projected reply walks to the
        // granted subscribe slot, which must be the typed union carrying
        // the REAL registered id.
        assert_eq!(
            value_len(&stashed),
            Ok(stashed.len()),
            "no bytes remain after the reply"
        );
        let body = projected_envelope_body(&stashed)
            .expect("the reply is the numeric DbResponse::Batch envelope");
        let entries = raw_map_entries(body).expect("the batch body is a complete map");
        let id_bytes = entries
            .iter()
            .find(|entry| entry.id == Some(0))
            .expect("the batch body carries field 0 (id)")
            .value;
        let id: QueryValue = rmp_from_slice(id_bytes).expect("the batch id decodes");
        assert_eq!(id, QueryValue::Int(1), "the batch id is echoed unchanged");
        let results = results_field(body).expect("the batch body carries the results map");
        let granted = slot_result(results, 0).expect("the granted alias is present");
        let slot = value_slot(granted).expect("the granted alias has a typed value slot");
        let checked = read_slot("s", slot, ExpectedGrant::Subscribe { sources_count: 1 })
            .expect("the granted slot is the expected typed subscribe grant");
        assert_eq!(
            checked.sub(),
            Some(expected_sub),
            "the wire slot carries the real registered id"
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

// ---------------------------------------------------------------------------
// #2617 — `finalize_reply`'s checked budget reconciliation: an encoded reply
// larger than its upfront estimate is charged only while the cap and the
// session's reply-budget share have room.
// ---------------------------------------------------------------------------

/// A minimal batch reply with a FIXED `execution_time_us` and a `sub`
/// string of `pad_len` bytes, so the encoded length is stable and tunable.
fn plain_reply(pad_len: usize) -> DbResponse {
    let mut results: TMap<String, QueryResult> = Default::default();
    results.insert(
        "s".to_string(),
        QueryResult {
            value: Some(QueryResultValue::Call(dval_from_query_value(
                &QueryValue::Str("p".repeat(pad_len)),
                None,
            ))),
            ..Default::default()
        },
    );
    DbResponse::Batch {
        response: BatchResponse {
            id: 1,
            results: remap_slots(results),
            execution_plan: vec![],
            edge_provenance: Default::default(),
            execution_time_us: 5,
            transaction: None,
            interner_delta: Default::default(),
        },
    }
}

fn encoded_len(reply: &DbResponse) -> usize {
    let (encoded, projected) = encode_activation_reply(reply, None);
    assert!(!projected, "a plain reply is not projected");
    encoded.expect("plain reply encodes").len()
}

fn encoded_bytes(reply: &DbResponse) -> Vec<u8> {
    let (encoded, _) = encode_activation_reply(reply, None);
    encoded.expect("plain reply encodes")
}

/// Drive `finalize_reply` with `guard`, scoped like a real dispatch task;
/// returns the refusal (if any) plus whatever serialized reply and guard
/// were stashed for the writer.
async fn finalize_with_guard(
    reply: &DbResponse,
    guard: Option<ByteBudgetGuard>,
) -> (Option<DbResponse>, Option<Vec<u8>>, Option<ByteBudgetGuard>) {
    run_with_guard_slot(async {
        let refusal = finalize_reply(reply, None, false, usize::MAX, guard);
        let stashed = take_stashed_serialized_response();
        let guard = take_stashed_guard();
        (refusal, stashed, guard)
    })
    .await
}

/// Assert the canonical `server_busy` budget refusal: nothing stashed.
fn assert_budget_refused(refusal: &Option<DbResponse>, stashed: &Option<Vec<u8>>) {
    let Some(DbResponse::Error { fault }) = refusal else {
        panic!("a reply past the budget must refuse, got {refusal:?}");
    };
    assert_eq!(
        crate::db_handler::db_fault_label(fault),
        "server_busy",
        "a budget refusal is `server_busy`, not a size refusal"
    );
    assert!(stashed.is_none(), "the refused reply is never stashed");
}

/// An underestimated reply within the session's share reconciles to the
/// measured size and is stashed for the writer.
#[tokio::test]
async fn underestimated_reply_grows_within_the_share_and_stashes() {
    let reply = plain_reply(1);
    let total = encoded_len(&reply);
    let budget = ByteBudget::new(Some(total * 2));
    let session = [0xA1; 32];
    let guard = budget.acquire_for_session(session, total - 1).await;

    let expected = encoded_bytes(&reply);
    let (refusal, stashed, stashed_guard) = finalize_with_guard(&reply, Some(guard)).await;
    assert!(refusal.is_none(), "the underestimate fits the share");
    assert_eq!(stashed.as_ref(), Some(&expected));
    let stashed_guard = stashed_guard.expect("the reply stashes its guard");
    assert_eq!(stashed_guard.bytes_reserved(), total);
    assert_eq!(budget.used(), total);
}

/// SAME-session pre-held byte: the session's share is fully occupied after
/// the second request's estimate (`1 + total - 1 == share`), so the reply's
/// one growth byte refuses; the refused second reservation is dropped by
/// `finalize_reply` itself, leaving exactly the pre-held byte charged; the
/// competitor still gets its whole reply; an exact retry on the released
/// budget is accepted with zero growth.
#[tokio::test]
async fn same_session_preheld_byte_makes_one_growth_byte_refuse() {
    let reply = plain_reply(3);
    let total = encoded_len(&reply);
    // Share = cap / 2 = `total`: 1 pre-held + (total - 1) estimate fills it.
    let budget = ByteBudget::new(Some(total * 2));
    let session = [0xA1; 32];
    let competitor = [0xB2; 32];

    let preheld = budget.acquire_for_session(session, 1).await;
    let second = budget.acquire_for_session(session, total - 1).await;
    assert_eq!(budget.used(), total, "the share is exactly full");

    let (refusal, stashed, stashed_guard) = finalize_with_guard(&reply, Some(second)).await;
    assert_budget_refused(&refusal, &stashed);
    assert!(
        stashed_guard.is_none(),
        "a refused finalization holds no writer guard"
    );
    // `finalize_reply` dropped the refused second reservation: only the
    // pre-held byte remains charged.
    assert_eq!(budget.used(), 1);

    // The competitor (another session) still gets its whole reply.
    let competitor_reply = plain_reply(3);
    let competitor_guard = budget.acquire_for_session(competitor, total).await;
    let (competitor_refusal, competitor_stash, competitor_stashed_guard) =
        finalize_with_guard(&competitor_reply, Some(competitor_guard)).await;
    assert!(
        competitor_refusal.is_none(),
        "the competing session must not be blocked: {competitor_refusal:?}"
    );
    assert!(competitor_stash.is_some());
    let competitor_stashed_guard = competitor_stashed_guard.expect("competitor guard");
    assert_eq!(competitor_stashed_guard.bytes_reserved(), total);
    drop(competitor_stashed_guard);
    drop(competitor_stash);

    // Release everything; an EXACT estimate is then accepted with zero
    // growth.
    drop(preheld);
    let exact = budget.acquire_for_session(session, total).await;
    let (refusal, stashed, stashed_guard) = finalize_with_guard(&reply, Some(exact)).await;
    assert!(refusal.is_none(), "an exact estimate needs no growth");
    assert!(stashed.is_some());
    let stashed_guard = stashed_guard.expect("exact retry stashes");
    assert_eq!(
        stashed_guard.bytes_reserved(),
        total,
        "zero growth keeps the reservation at the measured size"
    );
    drop(stashed_guard);
    drop(stashed);
    assert_eq!(budget.used(), 0);
}

/// A competitor plus a one-byte third holder make the growth byte a GLOBAL
/// refusal (`used + 1` would be `2 * total + 1 > cap`): same `server_busy`,
/// nothing stashed, and the refused estimate is released by
/// `finalize_reply` itself — only the competitor's reply and the third
/// holder's byte stay charged.
#[tokio::test]
async fn global_full_budget_refuses_the_growth_byte() {
    let reply = plain_reply(3);
    let total = encoded_len(&reply);
    let budget = ByteBudget::new(Some(total * 2));
    let competitor = [0xC3; 32];
    let third = [0xD4; 32];
    let session = [0xA1; 32];

    let competitor_guard = budget.acquire_for_session(competitor, total).await;
    let third_guard = budget.acquire_for_session(third, 1).await;
    let guard = budget.acquire_for_session(session, total - 1).await;
    assert_eq!(budget.used(), total * 2, "the global gate is exactly full");

    let (refusal, stashed, stashed_guard) = finalize_with_guard(&reply, Some(guard)).await;
    assert_budget_refused(&refusal, &stashed);
    assert!(
        stashed_guard.is_none(),
        "a refused finalization holds no writer guard"
    );
    // The refused estimate was dropped by `finalize_reply` itself.
    assert_eq!(budget.used(), total + 1);
    drop(third_guard);
    drop(competitor_guard);
    assert_eq!(budget.used(), 0);
}

/// A reply smaller than its estimate shrinks the reservation down to the
/// measured size; nothing is over-charged.
#[tokio::test]
async fn a_smaller_reply_shrinks_the_reservation() {
    let big = plain_reply(64);
    let total = encoded_len(&big);
    let small = plain_reply(1);
    let small_len = encoded_len(&small);
    assert!(small_len < total);
    let budget = ByteBudget::new(Some(total * 2));
    let session = [0xA1; 32];
    let guard = budget.acquire_for_session(session, total).await;

    let expected = encoded_bytes(&small);
    let (refusal, stashed, stashed_guard) = finalize_with_guard(&small, Some(guard)).await;
    assert!(refusal.is_none(), "a smaller reply always fits");
    assert_eq!(stashed.as_ref(), Some(&expected));
    let stashed_guard = stashed_guard.expect("the reply stashes its guard");
    assert_eq!(
        stashed_guard.bytes_reserved(),
        small_len,
        "the reservation shrinks to the measured size"
    );
    drop(stashed_guard);
    drop(stashed);
    assert_eq!(budget.used(), 0);
}
