use shamir_collections::{new_map, TMap};
use shamir_db::access::Actor;
use shamir_db::ShamirDb;
use shamir_query_types::batch::{
    bind_event_call, bind_event_sub_batch, BatchError, BatchOp, BatchRequest, BatchResponse,
    EventValues, ExecPolicy, LimitKind, QueryEntry, SubBatchOp,
};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{OpSlot, ScopeTable};
use shamir_query_types::subscription_wire::{
    encode_subscription_data, SubscriptionData, SubscriptionWireError,
};
use shamir_query_types::wire::WireFaultCode;
use shamir_tx::changefeed::RecordChange;
use shamir_tx::ChangeOp;

use crate::subscriptions::payload::{make_error_data, make_reactive_error_data};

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

fn encode_reactive_success(response: BatchResponse) -> Result<Vec<u8>, SubscriptionWireError> {
    encode_subscription_data(&SubscriptionData::ReactiveSuccess(Box::new(response)))
}

fn reactive_failure() -> Result<Vec<u8>, SubscriptionWireError> {
    make_reactive_error_data()
}

/// A result over its bound is told by name, as one that has no room in a frame.
fn reactive_refusal(error: &BatchError) -> Result<Vec<u8>, SubscriptionWireError> {
    match error {
        BatchError::LimitExceeded {
            kind: LimitKind::ResultBytes,
            ..
        } => make_error_data(WireFaultCode::ResultTooLarge),
        _ => reactive_failure(),
    }
}

/// The values of one change's event; `key` is the hex of its raw key.
fn event_values<'a>(
    change: &'a RecordChange,
    key: &'a str,
    commit_version: u64,
) -> EventValues<'a> {
    EventValues {
        table: &change.table,
        op: match change.op {
            ChangeOp::Put => "put",
            ChangeOp::Delete => "delete",
        },
        key,
        commit_version: commit_version as i64,
    }
}

/// Unwrap the numeric wrapper result into the child `BatchResponse`,
/// preserving every child slot key verbatim.
pub(crate) fn unwrap_reactive_wrapper(
    wrapper: BatchResponse,
) -> Result<BatchResponse, &'static str> {
    if wrapper.results.len() != 1 {
        return Err("reactive wrapper must return exactly one result");
    }
    let Some(result) = wrapper.results.get(&OpSlot(0)) else {
        return Err("reactive wrapper result missing at slot 0");
    };
    if result.skipped {
        return Err("reactive wrapper result was skipped");
    }
    let Some(QueryResultValue::SubBatch(children)) = result.value.as_ref() else {
        return Err("reactive wrapper result was not a sub-batch");
    };
    let mut results = new_map();
    for (slot, child) in children {
        results.insert(*slot, child.clone());
    }
    Ok(BatchResponse::default()
        .with_id(wrapper.id)
        .with_results(results)
        .with_execution_plan(wrapper.execution_plan)
        .with_edge_provenance(wrapper.edge_provenance)
        .with_execution_time_us(wrapper.execution_time_us)
        .with_transaction(wrapper.transaction)
        .with_interner_delta(Default::default()))
}

/// Execute a reactive sub-batch under the subscribing actor and return its
/// encoded `SubscriptionData::ReactiveSuccess` response (or reactive error).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_reactive_batch(
    db: &ShamirDb,
    db_name: &str,
    repo: &str,
    actor: &Actor,
    sub_batch: &SubBatchOp,
    change: &RecordChange,
    commit_version: u64,
    policy: &ExecPolicy,
) -> Result<Vec<u8>, SubscriptionWireError> {
    // Every delivery binds its own copy: nothing of one event reaches another.
    let mut sub_batch = sub_batch.clone();
    let key = hex::encode(&change.key);
    let event = event_values(change, &key, commit_version);
    if bind_event_sub_batch(&mut sub_batch, &event).is_err() {
        return reactive_failure();
    }
    let scope_fence = live_scope_fence(db, db_name, repo)
        .await
        .map(|s| vec![s])
        .unwrap_or_default();
    if sub_batch.bind.is_empty() {
        let mut child = sub_batch.batch;
        child.scopes = scope_fence;
        child.limits = policy.caps.clone();
        return match db
            .execute_with_policy(actor.clone(), db_name, &child, policy.clone())
            .await
        {
            Ok(response) => encode_reactive_success(response),
            Err(error) => reactive_refusal(&error),
        };
    }
    let id = sub_batch.batch.id;
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Batch(SubBatchOp {
                batch: {
                    let mut batch = sub_batch.batch;
                    batch.limits = policy.caps.clone();
                    batch
                },
                bind: sub_batch.bind,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let wrapper = BatchRequest::default()
        .with_id(id)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(policy.caps.clone())
        .with_interner_epochs(Default::default())
        .with_scopes(scope_fence);
    match db
        .execute_with_policy(actor.clone(), db_name, &wrapper, policy.clone())
        .await
    {
        Ok(wrapper_response) => match unwrap_reactive_wrapper(wrapper_response) {
            Ok(inner) => encode_reactive_success(inner),
            Err(_) => reactive_failure(),
        },
        Err(error) => reactive_refusal(&error),
    }
}

/// Execute a reactive Call directly under the subscribing actor and return its
/// encoded `SubscriptionData::ReactiveSuccess` response (or reactive error).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_reactive_call(
    db: &ShamirDb,
    db_name: &str,
    repo: &str,
    actor: &Actor,
    call_op: &shamir_query_types::call::CallOp,
    change: &RecordChange,
    commit_version: u64,
    policy: &ExecPolicy,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let mut call_op = call_op.clone();
    let key = hex::encode(&change.key);
    bind_event_call(&mut call_op, &event_values(change, &key, commit_version));
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Call(call_op),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let batch = BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(policy.caps.clone())
        .with_interner_epochs(Default::default())
        .with_scopes(
            live_scope_fence(db, db_name, repo)
                .await
                .map(|scope| vec![scope])
                .unwrap_or_default(),
        );
    match db
        .execute_with_policy(actor.clone(), db_name, &batch, policy.clone())
        .await
    {
        Ok(response) => {
            if response.results.len() == 1
                && response
                    .results
                    .get(&OpSlot(0))
                    .is_some_and(|result| !result.skipped)
            {
                encode_reactive_success(response)
            } else {
                reactive_failure()
            }
        }
        Err(error) => reactive_refusal(&error),
    }
}
