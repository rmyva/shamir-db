//! Dictionary fencing of network requests. The engine facade verifies and pins
//! the declared scopes of an execution; here live the refusals only the wire
//! layer can give: undeclared field ids, undeclared reads and subscriptions,
//! control-op fences, a transaction's stale scope and the fences of cursors and
//! point reads.

use std::sync::Arc;

use shamir_db::access::Actor;
use shamir_db::engine::repo::RepoInstance;
use shamir_db::query::batch::{check_field_scopes, BatchError, BatchOp, BatchRequest};
use shamir_db::ShamirDb;
use shamir_query_types::batch::{keyed_reply_repos, BatchTreeVisitor};
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::DbResponse;

use super::super::subscribe_prevalidate;
use crate::db_handler::cursor_handlers::error_response;

/// The refusal of a request whose declared dictionary is not the live one.
pub(crate) fn dictionary_mismatch(repo: &str) -> BatchError {
    BatchError::query_coded(
        "",
        "dictionary_mismatch",
        format!("scope incarnation does not match the live dictionary of repo '{repo}'"),
    )
}

/// A declared dictionary fence with its scope slot as the positive marker.
fn marked_dictionary_mismatch(repo: &str, scope_slot: u64) -> BatchError {
    let mut fault = shamir_query_types::wire::WireFault::code(
        shamir_query_types::wire::WireFaultCode::DictionaryMismatch,
    );
    fault.repo = Some(scope_slot);
    BatchError::Rejected {
        alias: String::new(),
        message: format!(
            "scope incarnation does not match the live dictionary of repo '{repo}'"
        ),
        fault: Box::new(fault),
    }
}

/// Whether `incarnation` names the live dictionary of `repo`. Memory only.
pub(crate) fn dictionary_is(repo: &RepoInstance, incarnation: &[u8]) -> bool {
    repo.write_domain()
        .current_dictionary_incarnation()
        .is_some_and(|live| live.as_slice() == incarnation)
}

/// Refuse field ids sent without their scope, and a read or subscription that
/// declares no dictionary. A missing database keeps its own `unknown_db`
/// refusal.
pub(crate) async fn preflight(
    db: &ShamirDb,
    db_name: &str,
    actor: &Actor,
    batch: &BatchRequest,
) -> Option<DbResponse> {
    db.get_db(db_name)?;
    if let Err(error) = check_field_scopes(batch, db_name) {
        return Some(error_response(&error));
    }
    let repo = undeclared_repo(db, db_name, actor, batch).await?;
    Some(error_response(&marked_dictionary_mismatch(
        &repo,
        batch.scopes.len() as u64,
    )))
}

/// The first repository the batch reads, writes or subscribes to without
/// declaring its dictionary. Only a live one whose dictionary `actor` may
/// fetch counts: any other keeps its own refusal and tells nothing.
async fn undeclared_repo(
    db: &ShamirDb,
    db_name: &str,
    actor: &Actor,
    batch: &BatchRequest,
) -> Option<String> {
    for repo in keyed_reply_repos(&batch.queries) {
        if batch.scopes.iter().any(|scope| scope.repo == repo)
            || db
                .get_db(db_name)
                .and_then(|db| db.get_repo(repo))
                .is_none()
        {
            continue;
        }
        if db
            .authorize_dictionary_read(actor, db_name, repo)
            .await
            .is_ok()
        {
            return Some(repo.to_owned());
        }
    }
    None
}

/// Everything a stateless batch needs before execution. `Ok(None)` means the
/// request goes to the engine unchanged.
pub(crate) async fn prepare(
    db: &Arc<ShamirDb>,
    db_name: &str,
    actor: &Actor,
    batch: &BatchRequest,
) -> Result<Option<BatchRequest>, Box<DbResponse>> {
    if let Some(refusal) = preflight(db, db_name, actor, batch).await {
        return Err(Box::new(refusal));
    }
    let prepared = subscribe_prevalidate::prepare(db, db_name, actor, batch).await?;
    Ok(with_control_fences(batch, prepared))
}

/// Dictionary dump/touch carry their own fence: declare it as a scope, so the
/// facade verifies it before anything runs and pins the repository.
pub(crate) fn with_control_fences(
    batch: &BatchRequest,
    prepared: Option<BatchRequest>,
) -> Option<BatchRequest> {
    let fences: Vec<ScopeTable> = BatchTreeVisitor::new(&batch.queries)
        .filter_map(|visit| match &visit.entry.op {
            BatchOp::InternerDump(op) => op.incarnation.map(|inc| ScopeTable {
                repo: op.interner_dump.clone(),
                incarnation: inc.to_vec(),
            }),
            BatchOp::InternerTouch(op) => Some(ScopeTable {
                repo: op.interner_touch.clone(),
                incarnation: op.incarnation.to_vec(),
            }),
            _ => None,
        })
        .collect();
    if fences.is_empty() {
        return prepared;
    }
    let mut fenced = prepared.unwrap_or_else(|| batch.clone());
    fenced.scopes.extend(fences);
    Some(fenced)
}

/// A transaction batch declaring a dictionary that is not the live one. The
/// flag says the transaction's repository is gone too, so its handle (and
/// record locks) must be released; otherwise the transaction stays usable.
pub(crate) fn stale_tx_scope(
    db: &ShamirDb,
    db_name: &str,
    repo_name: &str,
    scopes: &[ScopeTable],
    bound: Option<&RepoInstance>,
) -> Option<(DbResponse, bool)> {
    let live = |repo: &str| db.get_db(db_name).and_then(|db| db.get_repo(repo));
    let stale = scopes.iter().enumerate().find(|(_, scope)| {
        !live(&scope.repo).is_some_and(|repo| dictionary_is(&repo, &scope.incarnation))
    })?;
    let (scope_slot, stale) = stale;
    let gone = bound.is_some_and(|bound| {
        !live(repo_name).is_some_and(|repo| Arc::ptr_eq(repo.write_domain(), bound.write_domain()))
    });
    Some((
        error_response(&marked_dictionary_mismatch(&stale.repo, scope_slot as u64)),
        gone,
    ))
}
