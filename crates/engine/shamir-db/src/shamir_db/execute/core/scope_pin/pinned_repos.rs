//! The repositories a request's scope table names, pinned to the instances
//! whose dictionary incarnation it declared.

use std::sync::Arc;

use shamir_query_types::read::ScopeTable;

use crate::engine::db_instance::db_instance::DbInstance;
use crate::engine::repo::RepoInstance;
use crate::query::batch::BatchError;

/// Every name resolution of one execution goes through these instances for
/// the declared repositories, so a drop or re-create after [`Self::bind`]
/// never redirects the request's field ids to another dictionary.
#[derive(Clone, Default)]
pub(crate) struct PinnedRepos {
    repos: Option<Arc<[RepoInstance]>>,
}

impl PinnedRepos {
    /// Verify every declared scope against the live repository and pin it.
    /// Reads only memory. A request without scopes pins nothing; a missing
    /// database is left to the caller's own `unknown_db` refusal.
    pub(crate) fn bind(db: Option<&DbInstance>, scopes: &[ScopeTable]) -> Result<Self, BatchError> {
        let Some(db) = db.filter(|_| !scopes.is_empty()) else {
            return Ok(Self::default());
        };
        let mut repos = Vec::with_capacity(scopes.len());
        for (scope_index, scope) in scopes.iter().enumerate() {
            let live = db.get_repo(&scope.repo).filter(|repo| {
                repo.write_domain()
                    .current_dictionary_incarnation()
                    .is_some_and(|live| live.as_slice() == scope.incarnation.as_slice())
            });
            let Some(repo) = live else {
                let mut fault = shamir_query_types::wire::WireFault::code(
                    shamir_query_types::wire::WireFaultCode::DictionaryMismatch,
                );
                fault.repo = Some(scope_index as u64);
                return Err(BatchError::Rejected {
                    alias: String::new(),
                    message: format!(
                        "scope incarnation does not match the live dictionary of repo '{}'",
                        scope.repo
                    ),
                    fault: Box::new(fault),
                });
            };
            repos.push(repo);
        }
        Ok(Self {
            repos: Some(repos.into()),
        })
    }

    /// The pinned instance for `repo`, if the request declared it.
    pub(crate) fn get(&self, repo: &str) -> Option<&RepoInstance> {
        self.repos
            .as_deref()?
            .iter()
            .find(|pinned| pinned.name() == repo)
    }

    /// Pin the distinct repositories the transactional request's data ops
    /// target — the root and every nested body (the same recursive
    /// `distinct_repos` walk the engine's transactional executor uses for
    /// root selection). Scoped repositories keep their scope-authorized
    /// instance. A missing name is refused: the transactional root must not
    /// silently fall back to a later live lookup.
    pub(crate) fn extend_repos(
        &self,
        db: &DbInstance,
        repo_names: impl IntoIterator<Item = String>,
    ) -> Result<Self, BatchError> {
        let mut repos = self
            .repos
            .as_deref()
            .map(|pinned| pinned.to_vec())
            .unwrap_or_default();
        for repo_name in repo_names {
            if repos.iter().any(|repo| repo.name() == repo_name) {
                continue;
            }
            let Some(repo) = db.get_repo(&repo_name) else {
                return Err(BatchError::QueryError {
                    alias: String::new(),
                    message: format!("Repository '{}' not found", repo_name),
                    code: None,
                });
            };
            repos.push(repo);
        }
        Ok(if repos.is_empty() {
            self.clone()
        } else {
            Self {
                repos: Some(Arc::from(repos)),
            }
        })
    }

    /// Pin the exact repository instances accepted by an interactive
    /// transaction's binding check. Reuse a scope pin when present; otherwise
    /// the one lookup that checks `bound_to` is also retained for resolution.
    pub(crate) fn bind_tx_repos(
        &self,
        db: &DbInstance,
        repo_names: impl IntoIterator<Item = String>,
        tx: &crate::engine::tx::TxContext,
    ) -> Result<Self, BatchError> {
        let mut repos = None;
        for repo_name in repo_names {
            if let Some(repo) = self.get(&repo_name) {
                if !tx.bound_to(repo.per_table_mvcc()) {
                    return Err(BatchError::query_coded(
                        "",
                        "tx_wrong_repo",
                        format!("Repository '{}' does not match the transaction", repo_name),
                    ));
                }
                continue;
            }

            let Some(repo) = db
                .get_repo(&repo_name)
                .filter(|repo| tx.bound_to(repo.per_table_mvcc()))
            else {
                return Err(BatchError::query_coded(
                    "",
                    "tx_wrong_repo",
                    format!("Repository '{}' does not match the transaction", repo_name),
                ));
            };
            repos
                .get_or_insert_with(|| {
                    self.repos
                        .as_deref()
                        .map(|pinned| pinned.to_vec())
                        .unwrap_or_default()
                })
                .push(repo);
        }

        Ok(match repos {
            Some(repos) => Self {
                repos: Some(Arc::from(repos)),
            },
            None => self.clone(),
        })
    }

    /// The instance a request operation on `repo` must use.
    pub(crate) fn resolve(&self, db: &DbInstance, repo: &str) -> Option<RepoInstance> {
        self.get(repo).cloned().or_else(|| db.get_repo(repo))
    }

    /// For catalogue DDL, which persists by NAME: under the namespace guard,
    /// refuse if the declared repository is no longer the live one. Earlier
    /// operations of the batch may have run, so this is not the retryable
    /// `dictionary_mismatch`.
    pub(crate) fn require_live(
        &self,
        db: Option<&DbInstance>,
        repo: &str,
    ) -> Result<(), BatchError> {
        let Some(pinned) = self.get(repo) else {
            return Ok(());
        };
        let still_live = db
            .and_then(|db| db.get_repo(repo))
            .is_some_and(|live| Arc::ptr_eq(live.write_domain(), pinned.write_domain()));
        if still_live {
            Ok(())
        } else {
            Err(BatchError::query_coded(
                "",
                "repository_replaced",
                format!("repo '{repo}' was replaced while the batch was running"),
            ))
        }
    }
}
