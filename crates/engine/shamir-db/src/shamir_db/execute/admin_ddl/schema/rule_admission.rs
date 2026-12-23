//! Which rules a request may set. A migration journaled by an earlier server is
//! resumed with the rules that server admitted.

use std::future::Future;

use shamir_query_types::read::IdPath;
use shamir_types::core::interner::InternerKey;

use crate::query::admin::FieldRuleDto;
use crate::query::batch::BatchError;
use crate::shamir_db::shamir_db::schema_management::rule_fault;

use super::admin_dispatch::ShamirAdminExecutor;

tokio::task_local! {
    static JOURNALED: ();
}

/// Run `work`; `journaled` marks the resumption of a journaled migration.
pub(super) async fn with_journaled_rules<F: Future>(journaled: bool, work: F) -> F::Output {
    if journaled {
        JOURNALED.scope((), work).await
    } else {
        work.await
    }
}

impl ShamirAdminExecutor {
    /// Refuse a rule of `repo` that could not be enforced as written.
    pub(super) async fn check_rule_constraints(
        &self,
        repo: &str,
        rules: &[FieldRuleDto],
    ) -> Result<(), BatchError> {
        if JOURNALED.try_with(|()| ()).is_ok() {
            return Ok(());
        }
        let Some((rule, fault)) = rules
            .iter()
            .find_map(|rule| Some((rule, rule_fault(rule)?)))
        else {
            return Ok(());
        };
        let field = self.rule_field(repo, &rule.path).await;
        Err(BatchError::QueryError {
            alias: String::new(),
            message: format!("field '{field}': {fault}"),
            code: Some("bad_schema".to_string()),
        })
    }

    /// The dotted spelling of a rule's field; its ids when they have none.
    async fn rule_field(&self, repo: &str, path: &IdPath) -> String {
        self.spelled_field(repo, path)
            .await
            .unwrap_or_else(|| format!("{path:?}"))
    }

    async fn spelled_field(&self, repo: &str, path: &IdPath) -> Option<String> {
        let manager = self
            .shamir
            .resolve_repo_interner(&self.db_name, repo)
            .await
            .ok()?;
        let interner = manager.get().await.ok()?;
        let names = path
            .segments()
            .iter()
            .map(|id| {
                let name = interner.get_str(&InternerKey::new(id.get()))?;
                Some(name.to_string())
            })
            .collect::<Option<Vec<_>>>()?;
        Some(names.join("."))
    }
}
