//! The dictionaries that name the field ids of earlier operations' results.

use std::sync::Arc;

use shamir_collections::TFxMap;
use shamir_query_types::batch::{distinct_repos, BatchTreeVisitor};
use shamir_query_types::read::OpSlot;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map_wc, TMap};
use tokio::sync::OnceCell;

use crate::query::batch::{BatchOp, BatchResolver, QueryEntry};
use crate::query::filter::{Producers, ResultNames};
use crate::query::read::QueryResult;

type Loaded = TFxMap<String, Arc<OnceCell<Interner>>>;

/// The repository an operation's result belongs to, if exactly one.
fn own_repo(op: &BatchOp) -> Option<String> {
    if let Some(table) = op.table_ref() {
        return Some(table.repo.clone());
    }
    let body = match op {
        BatchOp::Call(call) => return Some(call.repo.clone()),
        BatchOp::Batch(sub) => &sub.batch.queries,
        BatchOp::ForEach(each) => &each.batch.queries,
        _ => return None,
    };
    let mut repos = distinct_repos(body).into_iter();
    repos.next().filter(|_| repos.next().is_none())
}

fn body(op: &BatchOp) -> Option<&TMap<OpSlot, QueryEntry>> {
    match op {
        BatchOp::Batch(sub) => Some(&sub.batch.queries),
        BatchOp::ForEach(each) => Some(&each.batch.queries),
        _ => None,
    }
}

/// Recurses as deep as the batch nests, which planning bounds.
fn names_of(op: &BatchOp, loaded: &Loaded) -> ResultNames {
    let own = own_repo(op).and_then(|repo| loaded.get(&repo).cloned());
    let mut nested = Producers::default();
    for (slot, entry) in body(op).into_iter().flatten() {
        nested.insert(*slot, names_of(&entry.op, loaded));
    }
    ResultNames::new(own, nested)
}

/// Nothing is loaded for an operation that refers to no result. A repository
/// that does not resolve is left to the producing operation's own error.
pub(in crate::query::batch) async fn load_producers(
    queries: &TMap<OpSlot, QueryEntry>,
    resolved_refs: &TMap<OpSlot, QueryResult>,
    resolver: &dyn BatchResolver,
) -> Option<Arc<Producers>> {
    if resolved_refs.is_empty() {
        return None;
    }
    let referenced: Vec<(OpSlot, &QueryEntry)> = resolved_refs
        .keys()
        .filter_map(|slot| queries.get(slot).map(|entry| (*slot, entry)))
        .collect();
    let mut repos: Vec<String> = Vec::new();
    for (_, entry) in &referenced {
        repos.extend(own_repo(&entry.op));
        if let Some(body) = body(&entry.op) {
            repos.extend(BatchTreeVisitor::new(body).filter_map(|visit| own_repo(&visit.entry.op)));
        }
    }
    let mut loaded = Loaded::default();
    for name in repos {
        if loaded.contains_key(&name) {
            continue;
        }
        let Ok(repo) = resolver.resolve_repo(&name).await else {
            continue;
        };
        let Ok(manager) = repo.repo_interner().await else {
            continue;
        };
        if manager.get().await.is_ok() {
            loaded.insert(name, manager.interner_cell());
        }
    }
    let mut producers: Producers = new_map_wc(referenced.len());
    for (slot, entry) in referenced {
        producers.insert(slot, names_of(&entry.op, &loaded));
    }
    Some(Arc::new(producers))
}
