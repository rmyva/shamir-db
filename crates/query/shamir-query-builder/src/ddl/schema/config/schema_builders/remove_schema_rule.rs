use crate::dict::{self, require_detached, DictError, FieldResolver};
use shamir_query_types::admin::RemoveSchemaRuleOp;
use shamir_query_types::batch::BatchOp;

/// Remove a rule from a table's schema by path.
pub fn remove_schema_rule<I, S>(table: impl Into<String>, path: I) -> RemoveSchemaRuleBuilder
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    RemoveSchemaRuleBuilder {
        table: table.into(),
        repo: "main".to_owned(),
        path: path.into_iter().map(Into::into).collect(),
    }
}

/// Builder for [`RemoveSchemaRuleOp`].
pub struct RemoveSchemaRuleBuilder {
    table: String,
    repo: String,
    path: Vec<String>,
}

impl RemoveSchemaRuleBuilder {
    /// Override the target repo (default `"main"`).
    pub fn repo(mut self, repo: impl Into<String>) -> Self {
        self.repo = repo.into();
        self
    }

    /// Finalize into a [`BatchOp`], lowering the textual rule path through
    /// `scope` (FK1 row 11: `path` is an `IdPath` on the wire). Refuses with
    /// [`DictError`] on an unresolved spelling — refresh (BatchOps 60/61)
    /// and retry; builders never allocate an ID implicitly. A scope that
    /// declares a repository is refused (use
    /// [`Batch::try_remove_schema_rule`](crate::batch::Batch::try_remove_schema_rule)).
    pub fn build(self, scope: &dyn FieldResolver) -> Result<BatchOp, DictError> {
        require_detached(scope)?;
        Ok(BatchOp::RemoveSchemaRule(RemoveSchemaRuleOp {
            remove_schema_rule: self.table,
            repo: self.repo,
            path: dict::id_path(scope, self.path)?,
        }))
    }
}
