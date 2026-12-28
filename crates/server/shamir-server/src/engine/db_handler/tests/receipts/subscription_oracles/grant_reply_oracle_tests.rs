//! Task #2262 oracles for the typed numeric grant ack: the projected
//! reply must be a complete numeric `DbResponse::Batch` envelope with
//! honest map counts, byte-identical (without grants) to the shared
//! encoder's own `DbResponse::Batch` encoding, fully decodable to its
//! end with the SW1 contextual reader, and a failed encode must surface
//! as an error response, never as success.

use shamir_db::access::Actor;

use shamir_query_types::batch::ExecPolicy;
use shamir_query_types::batch::{
    BatchOp, BatchRequest, BatchResponse, EdgeKind, InternerDelta, TransactionInfo,
};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::QueryResult;
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource, UnsubscribeOp};
use shamir_query_types::subscription_wire::{
    ExpectedGrant, SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
};
use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::DbResponse;
use shamir_query_types::write::DVal;
use shamir_query_types::TableRef;
use shamir_types::types::value::QueryValue;

use crate::db_handler::subscribe_handler::{
    activate_subscriptions, encode_activation_reply, failed_projection_reply, project_reply_bytes,
    ActivationRequest,
};
use crate::db_handler::tests::handlers::subscribe_handler_tests::sub_db_with_cap;
use crate::subscriptions::SubscriptionRegistry;

use super::projected_reply_walk::{
    projected_envelope_body, raw_map_entries, read_slot, remap_slots, results_field, slot_result,
    value_len, value_slot,
};

use shamir_collections::TMap;

fn subscribe_op() -> SubscribeOp {
    SubscribeOp {
        incarnations: false,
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
    let mut queries: TMap<OpSlot, shamir_query_types::batch::QueryEntry> = Default::default();
    for (index, (_alias, op)) in ops.into_iter().enumerate() {
        queries.insert(
            OpSlot(index as u64),
            shamir_query_types::batch::QueryEntry {
                op,
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
    }
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(shamir_query_types::batch::BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(Vec::new())
}

fn grant_placeholder() -> QueryResultValue {
    QueryResultValue::Grant(SubscriptionResultValue::Subscribe(SubscribeGrant::granted(
        1, 0,
    )))
}

fn unsub_placeholder() -> QueryResultValue {
    QueryResultValue::Grant(SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(
        0,
    )))
}

fn response_with_results(entries: Vec<(&str, Option<QueryResultValue>)>) -> BatchResponse {
    let mut results: TMap<String, QueryResult> = Default::default();
    for (alias, value) in entries {
        results.insert(alias.to_string(), QueryResult::default().set_value(value));
    }
    BatchResponse::default()
        .with_id(1)
        .with_results(remap_slots(results))
        .with_execution_plan(vec![])
        .with_edge_provenance(Default::default())
        .with_execution_time_us(5)
        .with_transaction(None)
        .with_interner_delta(Default::default())
}

/// DIFFERENTIAL ORACLE (task #2262 defects 1+2): for the same
/// `BatchResponse` WITHOUT any typed grant, the projected bytes must
/// equal `encode_reply(&DbResponse::Batch { response })` byte for byte —
/// over (a) all optional members absent, (b) all present, (c) a result
/// with present optional members next to a lean one. Catches BOTH the
/// missing envelope (a bare `BatchResponse` encode) AND a dishonest map
/// count (a constant struct length over skipped members), because the
/// shared encoder's derive computes every length from the members
/// actually written.
#[test]
fn projected_reply_without_grants_equals_the_db_response_batch_encode() {
    let committed = TransactionInfo::committed(1, 41, 42, true);
    // (a) all optional members absent (skipped).
    let minimal = response_with_results(vec![("s", None)]);
    // (b) all optional members present.
    let mut populated = response_with_results(vec![(
        "s",
        Some(QueryResultValue::Call(DVal::String("kept".into()))),
    )]);
    let mut edge = TMap::default();
    let mut inner = TMap::default();
    inner.insert(OpSlot(0), EdgeKind::DataFlow);
    edge.insert(OpSlot(0), inner);
    populated.edge_provenance = edge;
    populated.transaction = Some(committed.clone());
    let mut delta = TMap::default();
    delta.insert(
        "db0".to_string(),
        InternerDelta {
            epoch: 3,
            entries: vec![(1, "n".to_string())],
        },
    );
    populated.interner_delta = delta;
    // (c) a result with present optional members next to a lean one.
    let mut mixed = response_with_results(vec![("lean", None)]);
    let mut rich_results: TMap<OpSlot, QueryResult> = Default::default();
    rich_results.insert(
        OpSlot(0),
        QueryResult::default()
            .with_receipt(Some(committed))
            .set_value(Some(QueryResultValue::Call(DVal::String("kept".into())))),
    );
    rich_results.insert(OpSlot(1), QueryResult::default());
    mixed.results = rich_results;

    for response in [minimal, populated, mixed] {
        let projected = project_reply_bytes(&response, &[]).expect("the projected reply encodes");
        let reference = encode_reply(&DbResponse::Batch {
            response: response.clone(),
        })
        .expect("the reference reply encodes");
        assert_eq!(
            projected, reference,
            "the projected reply must equal the shared DbResponse::Batch encode byte for byte"
        );
    }
}

/// FULL-EXTENT ORACLE (task #2262 defect 1): with grants, the WHOLE ack
/// decodes to its end — the numeric `DbResponse::Batch` envelope, the
/// batch id, an ordinary alias with distinct content (unchanged), the
/// granted subscribe slot and the unsubscribe slot — with no bytes
/// remaining. Catches a bare-batch encode (no envelope), malformed maps
/// (dishonest counts) and any trailing garbage.
#[tokio::test]
async fn projected_reply_decodes_to_its_full_extent_with_checked_slots() {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let batch = batch_with_ops(vec![
        ("s", BatchOp::Subscribe(subscribe_op())),
        ("u", BatchOp::Unsubscribe(UnsubscribeOp { unsubscribe: 1 })),
    ]);
    let mut response = response_with_results(vec![
        ("s", Some(grant_placeholder())),
        ("u", Some(unsub_placeholder())),
        (
            "o",
            Some(QueryResultValue::Call(DVal::String(
                "ordinary content".into(),
            ))),
        ),
    ]);
    let mut activation = activate_subscriptions(
        ActivationRequest {
            conn: &conn,
            db: &db,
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
    let expected_sub = activation
        .grants()
        .iter()
        .find_map(|(_, grant)| match grant {
            shamir_query_types::subscription_wire::SubscriptionResultValue::Subscribe(grant) => {
                grant.sub
            }
            _ => None,
        })
        .expect("one granted subscribe");
    let (encoded, projected) =
        encode_activation_reply(&DbResponse::Batch { response }, Some(&activation));
    assert!(projected, "the numeric cohort projects the reply");
    let bytes = encoded.expect("the projected reply encodes");

    // Full extent: the whole frame is exactly one value.
    assert_eq!(
        value_len(&bytes),
        Ok(bytes.len()),
        "no bytes remain after the reply"
    );
    let body = projected_envelope_body(&bytes)
        .expect("the reply is the numeric DbResponse::Batch envelope (variant 3, field 0)");
    let entries = raw_map_entries(body).expect("the batch body is a complete map");
    let id_bytes = entries
        .iter()
        .find(|entry| entry.id == Some(0))
        .expect("the batch body carries field 0 (id)")
        .value;
    let id: QueryValue = rmp_serde::from_slice(id_bytes).expect("the echoed batch id decodes");
    assert_eq!(id, QueryValue::Int(1), "the batch id is echoed unchanged");

    let results = results_field(body).expect("the batch body carries the results map");
    // Ordinary alias with distinct content: unchanged, still a plain
    // string value at its slot.
    let ordinary = slot_result(results, 2).expect("the ordinary alias is present");
    let ordinary_slot = value_slot(ordinary).expect("the ordinary alias keeps a value slot");
    let ordinary_value: QueryValue =
        rmp_serde::from_slice(ordinary_slot).expect("the ordinary value decodes");
    assert_eq!(
        ordinary_value,
        QueryValue::Str("ordinary content".into()),
        "the ordinary alias content is unchanged"
    );
    // Granted subscribe slot: the typed union with the real id.
    let granted = slot_result(results, 0).expect("the granted alias is present");
    let granted_slot = value_slot(granted).expect("the granted alias has a typed value slot");
    let checked = read_slot(
        "s",
        granted_slot,
        ExpectedGrant::Subscribe { sources_count: 1 },
    )
    .expect("the granted slot is the expected typed subscribe grant");
    assert_eq!(
        checked.sub(),
        Some(expected_sub),
        "the wire slot carries the real registered id"
    );
    // Unsubscribe slot: the typed union echoing the ORIGINAL unsigned id.
    let unsub = slot_result(results, 1).expect("the unsubscribed alias is present");
    let unsub_slot = value_slot(unsub).expect("the unsubscribed alias has a typed value slot");
    let checked = read_slot("u", unsub_slot, ExpectedGrant::Unsubscribe { sub_id: 1 })
        .expect("the unsubscribe slot is the expected typed grant");
    assert_eq!(
        checked.unsubscribed_sub_id(),
        Some(1),
        "the wire slot echoes the original unsigned id"
    );

    activation.release_ok();
    assert_eq!(
        registry.count(),
        1,
        "the granted stream stays registered after the accepted ack"
    );
}

/// FAILED-ENCODE ORACLE (task #2262 defect 3, error-mapping half): the
/// replacement reply for a failed projected encode is the existing
/// `internal_error` response, so the caller can never fall back to a
/// fresh re-encode of the unprojected batch (which would show grants for
/// ids `finalize_reply`'s `abort()` is removing). There is no
/// deterministic trigger reachable through public `BatchResponse` data
/// (every wire type encodes cleanly), so the mapping function is tested
/// directly; the `abort()` + `Some(replacement)` wiring lives in
/// `finalize_reply`'s `Err` arm.
#[test]
fn a_failed_projection_encode_maps_to_the_internal_error_response() {
    let error = shamir_query_types::wire::preflight::ReplyEncodeError {
        source: rmp_serde::encode::Error::DepthLimitExceeded,
    };
    let reply = failed_projection_reply(&error);
    let DbResponse::Error { fault } = reply else {
        panic!("a failed encode must surface as a DbResponse::Error");
    };
    let (code, _) = crate::db_handler::db_fault_parts(&fault);
    assert_eq!(code, "internal_error");
}
