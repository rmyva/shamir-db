use shamir_collections::{new_map, TMap};
use shamir_db::access::Actor;
use shamir_db::ShamirDb;
use shamir_query_types::batch::{
    BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry, SubBatchOp,
};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{BindingSlot, OpSlot, ScopeTable};
use shamir_query_types::subscription_wire::{
    encode_subscription_data, SubscriptionData, SubscriptionWireError,
};
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};

use crate::subscriptions::payload::make_reactive_error_data;

/// The repo's live dictionary-incarnation scope fence, built the public way
/// (`shamir-db/tests/rename_repo_e2e/scope_util.rs`): write admission, then
/// the dictionary fence. `None` means the repo is unknown in this db — the
/// caller delivers without a fence and the engine refuses the op (never
/// invent an incarnation here).
pub(crate) async fn live_scope_fence(
    db: &ShamirDb,
    db_name: &str,
    repo: &str,
) -> Option<ScopeTable> {
    let instance = db.get_db(db_name)?;
    let repo_instance = instance.get_repo(repo)?;
    let permit = repo_instance.write_domain().admit().await.ok()?;
    let fence = repo_instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .ok()?;
    Some(ScopeTable {
        repo: repo.to_string(),
        incarnation: fence.incarnation.to_vec(),
    })
}

fn encode_reactive_success(
    response: BatchResponse,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    if matches!(codec, BodyCodec::Numeric) {
        encode_subscription_data(&SubscriptionData::ReactiveSuccess(Box::new(response)))
    } else {
        encode_reply(&response, codec)
            .map_err(|error| SubscriptionWireError::Encode(error.to_string()))
    }
}

/// Build a wrapper `BatchRequest` that wraps a sub-batch and execute it,
/// and return the msgpack-encoded response (or error bytes).
///
/// `$event.*` members are carried as `FilterValue::Reactive` selectors
/// inside the subscribed filters themselves (wire tag 16); no server-side
/// bind-map injection remains — the bind map is forwarded unchanged.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_reactive_batch(
    db: &ShamirDb,
    db_name: &str,
    repo: &str,
    actor: &Actor,
    sub_batch: &SubBatchOp,
    _change: &shamir_tx::changefeed::RecordChange,
    _commit_version: u64,
    query_limits: &BatchLimits,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Batch(SubBatchOp {
                batch: sub_batch.batch.clone(),
                bind: sub_batch.bind.clone(),
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let wrapper = BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        // Finding 2b-ii: honour the operator-configured limits, not the
        // hardcoded `BatchLimits::default()` — reactive re-queries run under
        // the subscribing actor and must obey that actor's configured caps.
        limits: query_limits.clone(),
        interner_epochs: Default::default(),
        // FK1: the source repo's live dictionary fence — the wrapper batch's
        // scope table must name the repo its ops reference.
        scopes: live_scope_fence(db, db_name, repo)
            .await
            .map(|scope| vec![scope])
            .unwrap_or_default(),
    };

    match db.execute_as(actor.clone(), db_name, &wrapper).await {
        Ok(response) => {
            // The subscriber's payload must carry the SUB-BATCH's own
            // response (its slots, e.g. `0`), not the internal `_sub`
            // wrapper: the nested body's result map is delivered under the
            // wrapper result's `value`.
            let nested = response
                .results
                .get(&OpSlot(0))
                .and_then(|result| result.value.clone());
            let payload = match nested {
                Some(QueryResultValue::SubBatch(map)) => {
                    let mut results = new_map();
                    for (slot, result) in map {
                        results.insert(slot, result);
                    }
                    BatchResponse {
                        id: response.id,
                        results,
                        execution_plan: response.execution_plan,
                        edge_provenance: response.edge_provenance,
                        execution_time_us: response.execution_time_us,
                        transaction: response.transaction,
                        interner_delta: response.interner_delta,
                    }
                }
                _ => response,
            };
            encode_reactive_success(payload, codec)
        }
        Err(e) => make_reactive_error_data(&e.to_string(), codec),
    }
}

/// Build a wrapper `BatchRequest` that wraps a Call op with `$event.*`
/// bindings, execute it, and return the msgpack-encoded response.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_reactive_call(
    db: &ShamirDb,
    db_name: &str,
    repo: &str,
    actor: &Actor,
    call_op: &shamir_query_types::call::CallOp,
    _change: &shamir_tx::changefeed::RecordChange,
    _commit_version: u64,
    query_limits: &BatchLimits,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    // Wrap the call inside a sub-batch. `$event.*` members are carried as
    // `FilterValue::Reactive` selectors (wire tag 16); the bind map stays
    // empty — no server-side injection remains.
    let bind: TMap<BindingSlot, FilterValue> = new_map();

    // Inner batch with a single Call op.
    let mut inner_queries: TMap<OpSlot, QueryEntry> = new_map();
    inner_queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Call(call_op.clone()),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let inner_batch = BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries: inner_queries,
        return_all: true,
        return_only: None,
        // Finding 2b-ii: operator limits, not the hardcoded default.
        limits: query_limits.clone(),
        interner_epochs: Default::default(),
        // FK1: the source repo's live dictionary fence.
        scopes: live_scope_fence(db, db_name, repo)
            .await
            .map(|scope| vec![scope])
            .unwrap_or_default(),
    };

    let mut outer_queries: TMap<OpSlot, QueryEntry> = new_map();
    outer_queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Batch(SubBatchOp {
                batch: inner_batch,
                bind,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let wrapper = BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries: outer_queries,
        return_all: true,
        return_only: None,
        // Finding 2b-ii: operator limits, not the hardcoded default.
        limits: query_limits.clone(),
        interner_epochs: Default::default(),
        // FK1: the source repo's live dictionary fence.
        scopes: live_scope_fence(db, db_name, repo)
            .await
            .map(|scope| vec![scope])
            .unwrap_or_default(),
    };

    match db.execute_as(actor.clone(), db_name, &wrapper).await {
        Ok(response) => encode_reactive_success(response, codec),
        Err(e) => make_reactive_error_data(&e.to_string(), codec),
    }
}
