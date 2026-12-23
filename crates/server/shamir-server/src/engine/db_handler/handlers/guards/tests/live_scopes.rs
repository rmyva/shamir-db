//! Test support: declare the live dictionary of every repository a batch reads,
//! as the clients do.

use shamir_db::ShamirDb;
use shamir_query_types::batch::{keyed_reply_repos, BatchRequest};

use crate::subscriptions::flow::reactive::live_scope_fence;

pub(crate) async fn declare_live_scopes(db: &ShamirDb, db_name: &str, batch: &mut BatchRequest) {
    let repos: Vec<String> = keyed_reply_repos(&batch.queries)
        .into_iter()
        .map(str::to_owned)
        .collect();
    for repo in repos {
        if batch.scopes.iter().any(|scope| scope.repo == repo) {
            continue;
        }
        if let Some(scope) = live_scope_fence(db, db_name, &repo).await {
            batch.scopes.push(scope);
        }
    }
}
