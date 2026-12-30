//! Server-side pre-activation validation of `Subscribe` ops and the
//! engine batch rewrite that hands their slots to the activation handler.
//!
//! The engine refuses every `Subscribe` op (`unsupported_operation`): a
//! typed `SubscribeGrant` carries exactly one of `sub` / `error`, and only
//! the server activation handler can mint the id or decide the refusal.
//! This module keeps that engine refusal for direct callers and lets the
//! server path pre-validate every source (the same checks the engine's
//! preflight and runner perform), send an executable placeholder at the
//! same op slot, and fill the executed slot with a typed pre-activation
//! grant that `activate_subscriptions` replaces with the real outcome.

use std::sync::Arc;

use shamir_collections::TMap;
use shamir_db::access::{Action, Actor, ResourcePath};
use shamir_db::query::filter::PatternBudget;
use shamir_db::ShamirDb;
use shamir_query_types::batch::{
    filter_reads_batch, subscription_reserved_field, BatchOp, BatchRequest, BatchResponse,
    BatchTreeVisitor, QueryEntry,
};
use shamir_query_types::filter::Filter;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscribe::{SubscribeOp, UnsubscribeOp};
use shamir_query_types::subscription_wire::{SubscribeGrant, SubscriptionResultValue};
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

use super::admin::is_coarse_admin_gate_exempt;
use crate::cursor_registry::retained_size;

/// Most sources one subscription may name.
const MAX_SUBSCRIPTION_SOURCES: usize = 64;

fn table_unavailable_response() -> Box<DbResponse> {
    Box::new(crate::db_handler::db_error_response(
        "unknown_table",
        "table is unavailable",
    ))
}

fn nested_subscribe_refusal() -> Box<DbResponse> {
    Box::new(crate::db_handler::db_error_response(
        "unsupported_operation",
        "nested subscriptions are not supported",
    ))
}

fn subscribe_placeholder(sources_count: usize) -> QueryResultValue {
    QueryResultValue::Grant(SubscriptionResultValue::Subscribe(SubscribeGrant::refused(
        sources_count as u64,
        WireFault::code(WireFaultCode::UnsupportedOperation),
    )))
}

/// Validate and (when present) rewrite the batch's `Subscribe` ops for
/// the engine. `Ok(None)` means the batch carries no `Subscribe` op and
/// the original batch goes to the engine unchanged; `Err` is the refusal
/// response for the whole request, produced before any execution.
pub(crate) async fn prepare(
    db: &Arc<ShamirDb>,
    db_name: &str,
    actor: &Actor,
    batch: &BatchRequest,
) -> Result<Option<BatchRequest>, Box<DbResponse>> {
    if let Some(refusal) = prevalidate_subscriptions(db, db_name, actor, batch).await {
        return Err(refusal);
    }
    Ok(rewrite_subscribe_batch(batch))
}

/// Validate every `Subscribe` op in the batch tree before execution.
///
/// Mirrors the engine's authorization preflight, executable-surface guards
/// and runner checks (table existence and READ access, filter depth/pattern
/// guards, single-repo gate, supported filter operators). `None` when the
/// batch has no `Subscribe` op; otherwise the first refusal, built with the
/// same legacy code classification the engine error would have produced.
async fn prevalidate_subscriptions(
    db: &Arc<ShamirDb>,
    db_name: &str,
    actor: &Actor,
    batch: &BatchRequest,
) -> Option<Box<DbResponse>> {
    if !has_subscribe_ops(&batch.queries) {
        return None;
    }
    if db
        .authorize_access(actor, &ResourcePath::database(db_name), Action::Read)
        .await
        .is_err()
    {
        return Some(Box::new(crate::db_handler::db_error_response(
            "access_denied",
            "access denied",
        )));
    }
    // As for every other op: an absent database is not an absent table.
    if db.get_db(db_name).is_none() {
        return Some(Box::new(crate::db_handler::db_error_response(
            "unknown_db",
            "database not found",
        )));
    }
    if BatchTreeVisitor::new(&batch.queries)
        .any(|visit| visit.depth > 0 && matches!(&visit.entry.op, BatchOp::Subscribe(_)))
    {
        return Some(nested_subscribe_refusal());
    }
    let mut patterns = PatternBudget::default();
    for visit in BatchTreeVisitor::new(&batch.queries) {
        let BatchOp::Subscribe(op) = &visit.entry.op else {
            continue;
        };
        // The bridge keeps the op as long as the subscription lives.
        if op.subscribe.len() > MAX_SUBSCRIPTION_SOURCES
            || !retained_size::fits(op, retained_size::MAX_RETAINED_QUERY_BYTES)
        {
            return Some(Box::new(crate::db_handler::db_error_response(
                "validation",
                "a subscription is too large: at most 64 sources and 256 KiB",
            )));
        }
        if matches!(actor, Actor::User(_)) && delivers_admin_ops(&op.deliver) {
            return Some(Box::new(crate::db_handler::db_error_response(
                "permission_denied",
                "a reactive delivery of admin ops requires superuser",
            )));
        }
        if delivers_audited_ops(&op.deliver) {
            return Some(Box::new(crate::db_handler::db_error_response(
                "unsupported_operation",
                "a reactive delivery may not run an audited operator action",
            )));
        }
        if delivers_server_reads(&op.deliver) {
            return Some(Box::new(crate::db_handler::db_error_response(
                "unsupported_operation",
                "a reactive delivery may not read the log, the audit log or the metrics",
            )));
        }
        if writes_into_a_source(op) {
            return Some(Box::new(crate::db_handler::db_error_response(
                "unsupported_operation",
                "a reactive delivery may not write into a table it subscribes to",
            )));
        }
        if let Err(refusal) = validate_subscribe(db, db_name, actor, op, &mut patterns).await {
            return Some(refusal);
        }
    }
    None
}

/// Rewrite every top-level `Subscribe` op into an executable
/// placeholder (`Unsubscribe(0)`), preserving op slots, `when`, `after`,
/// bindings and the rest of the batch unchanged. `None` when there is
/// nothing to rewrite (the caller keeps the original batch). Nested
/// subscribes are refused by pre-validation and are not rewritten.
fn rewrite_subscribe_batch(batch: &BatchRequest) -> Option<BatchRequest> {
    if !has_subscribe_ops(&batch.queries) {
        return None;
    }
    let mut rewritten = batch.clone();
    rewrite_queries(&mut rewritten.queries);
    Some(rewritten)
}

/// Replace the executed top-level `Subscribe` placeholder results with the
/// typed pre-activation subscribe grant. Skipped results and suppressed
/// (absent or value-cleared) results are left untouched so
/// `activate_subscriptions` registers only an executed, returned subscribe.
pub(crate) fn fill_subscribe_placeholders(batch: &BatchRequest, response: &mut BatchResponse) {
    for (slot, entry) in &batch.queries {
        let BatchOp::Subscribe(op) = &entry.op else {
            continue;
        };
        let Some(result) = response.results.get_mut(slot) else {
            continue;
        };
        if result.skipped || result.value.is_none() {
            continue;
        }
        result.value = Some(subscribe_placeholder(op.subscribe.len()));
    }
}

/// The delivery batch runs as the subscriber, past the superuser gate of
/// `Execute`, so the gate is applied to it here.
fn delivers_admin_ops(deliver: &DeliverMode) -> bool {
    let DeliverMode::Batch(sub) = deliver else {
        return false;
    };
    BatchTreeVisitor::new(&sub.batch.queries)
        .any(|visit| visit.entry.op.is_admin() && !is_coarse_admin_gate_exempt(&visit.entry.op))
}

/// A delivery batch runs outside the request, so no audit observer sees what
/// it does: the operations audited through that observer are refused in it.
fn delivers_audited_ops(deliver: &DeliverMode) -> bool {
    let DeliverMode::Batch(sub) = deliver else {
        return false;
    };
    BatchTreeVisitor::new(&sub.batch.queries).any(|visit| {
        matches!(
            visit.entry.op,
            BatchOp::AlterRepo(_) | BatchOp::CancelJournalHold(_)
        )
    })
}

/// The log, the audit log and the metrics are read by a request of their own,
/// never by the engine that runs a delivery. Reading the audit log is audited,
/// too.
fn delivers_server_reads(deliver: &DeliverMode) -> bool {
    let DeliverMode::Batch(sub) = deliver else {
        return false;
    };
    BatchTreeVisitor::new(&sub.batch.queries).any(|visit| {
        matches!(
            visit.entry.op,
            BatchOp::ReadLog(_) | BatchOp::ReadAudit(_) | BatchOp::ServerMetrics(_)
        )
    })
}

/// A subscription whose delivery writes: the write runs later, outside the
/// request, so the request itself is gated on it.
pub(crate) fn delivers_writes(op: &BatchOp) -> bool {
    let BatchOp::Subscribe(op) = op else {
        return false;
    };
    match &op.deliver {
        DeliverMode::Batch(sub) => {
            BatchTreeVisitor::new(&sub.batch.queries).any(|visit| visit.entry.op.is_write())
        }
        DeliverMode::Call(_) => true,
        DeliverMode::Records | DeliverMode::Keys => false,
    }
}

/// A delivery that writes into a source would raise the next event itself.
/// Writes made by a called function or a validator are not visible here.
fn writes_into_a_source(op: &SubscribeOp) -> bool {
    let DeliverMode::Batch(sub) = &op.deliver else {
        return false;
    };
    BatchTreeVisitor::new(&sub.batch.queries)
        .filter(|visit| visit.entry.op.is_write())
        .filter_map(|visit| visit.entry.op.table_ref())
        .any(|target| op.subscribe.iter().any(|source| source.table == *target))
}

fn has_subscribe_ops(queries: &TMap<OpSlot, QueryEntry>) -> bool {
    queries.values().any(|entry| match &entry.op {
        BatchOp::Subscribe(_) => true,
        BatchOp::Batch(sub) => has_subscribe_ops(&sub.batch.queries),
        BatchOp::ForEach(fe) => has_subscribe_ops(&fe.batch.queries),
        _ => false,
    })
}

fn rewrite_queries(queries: &mut TMap<OpSlot, QueryEntry>) {
    for entry in queries.values_mut() {
        if matches!(&entry.op, BatchOp::Subscribe(_)) {
            entry.op = BatchOp::Unsubscribe(UnsubscribeOp { unsubscribe: 0 });
        }
    }
}

async fn validate_subscribe(
    db: &Arc<ShamirDb>,
    db_name: &str,
    actor: &Actor,
    op: &SubscribeOp,
    patterns: &mut PatternBudget,
) -> Result<(), Box<DbResponse>> {
    // Compiled once and kept: an id no record can carry would stay wrong.
    if subscription_reserved_field(op).is_some() {
        return Err(Box::new(crate::db_handler::db_error_response(
            "unknown_field_id",
            "a subscription may not use a reserved absent field id",
        )));
    }
    for source in &op.subscribe {
        let member = db
            .get_db(db_name)
            .is_some_and(|db_handle| db_handle.has_table(&source.table.repo, &source.table.table));
        if !member {
            return Err(table_unavailable_response());
        }
        let path = ResourcePath::Table {
            db: db_name.to_string(),
            store: source.table.repo.clone(),
            table: source.table.table.clone(),
        };
        if db
            .authorize_access(actor, &path, Action::Read)
            .await
            .is_err()
        {
            return Err(table_unavailable_response());
        }
    }
    for source in &op.subscribe {
        if let Some(filter) = &source.filter {
            if let Err(message) = shamir_query_types::filter::check_filter_depth(filter) {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "nesting_too_deep",
                    message,
                )));
            }
            if let Err(message) =
                shamir_db::query::filter::check_filter_patterns_within(filter, patterns)
            {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "query", message,
                )));
            }
        }
    }
    let mut first_repo: Option<&str> = None;
    for source in &op.subscribe {
        match first_repo {
            None => first_repo = Some(source.table.repo.as_str()),
            Some(repo) if repo != source.table.repo.as_str() => {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "multi_repo_subscriptions_not_supported",
                    "multi-repo subscriptions not yet supported",
                )));
            }
            Some(_) => {}
        }
    }
    for source in &op.subscribe {
        if let Some(filter) = &source.filter {
            if let Some(unsupported) = unsupported_subscription_filter(filter) {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "subscription_filter_unsupported_operator",
                    format!("subscription filter uses unsupported operator: {unsupported}"),
                )));
            }
            // The engine never sees this filter: its own refusals belong here.
            if let Err(message) = shamir_db::query::filter::check_row_filter(filter) {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "validation",
                    message,
                )));
            }
            if filter_reads_batch(filter) {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "validation",
                    "a subscription filter runs outside a batch: $query, $param and the event \
                     have no value in it",
                )));
            }
        }
    }
    Ok(())
}

/// Mirrors the engine runner's live-bridge filter gate: the operators the
/// subscription bridge can evaluate per row, and the name reported for any
/// other operator.
fn unsupported_subscription_filter(filter: &Filter) -> Option<&'static str> {
    match filter {
        Filter::Eq { .. }
        | Filter::Ne { .. }
        | Filter::Gt { .. }
        | Filter::Gte { .. }
        | Filter::Lt { .. }
        | Filter::Lte { .. }
        | Filter::In { .. }
        | Filter::NotIn { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. } => None,
        Filter::And { filters } => filters.iter().find_map(unsupported_subscription_filter),
        Filter::Or { filters } => filters.iter().find_map(unsupported_subscription_filter),
        Filter::Not { filter } => unsupported_subscription_filter(filter),
        Filter::Like { .. } => Some("like"),
        Filter::ILike { .. } => Some("ilike"),
        Filter::Regex { .. } => Some("regex"),
        Filter::Contains { .. } => Some("contains"),
        Filter::ContainsAny { .. } => Some("contains_any"),
        Filter::ContainsAll { .. } => Some("contains_all"),
        Filter::Between { .. } => Some("between"),
        Filter::FieldEq { .. } => Some("field_eq"),
        Filter::Fts { .. } => Some("fts"),
        Filter::VectorSimilarity { .. } => Some("vector_similarity"),
        Filter::Computed { .. } => Some("computed"),
        Filter::ValueCompare { .. } => Some("value_compare"),
    }
}
