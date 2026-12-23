use crate::dict::{require_detached, FieldResolver};
use crate::write::BuilderError;
use shamir_query_types::admin::{AddSchemaRuleOp, FieldRuleDto};
use shamir_query_types::batch::BatchOp;

use super::field::FieldBuilder;

/// The rule payload accepted by [`AddSchemaRuleBuilder::rule`]: either an
/// already-resolved [`FieldRuleDto`] or a textual [`FieldBuilder`] whose
/// paths are lowered through the dictionary scope at `build(scope)` time
/// (FK1 row 11: the wire carries `IdPath`s, never spellings).
pub enum SchemaRule {
    /// Pre-resolved DTO (built via [`FieldBuilder::build`]).
    Dto(FieldRuleDto),
    /// Textual builder; resolved in `build(scope)`.
    Textual(FieldBuilder),
}

impl From<FieldRuleDto> for SchemaRule {
    fn from(rule: FieldRuleDto) -> Self {
        Self::Dto(rule)
    }
}

impl From<FieldBuilder> for SchemaRule {
    fn from(rule: FieldBuilder) -> Self {
        Self::Textual(rule)
    }
}

/// Add (or replace by path) a single rule in a table's schema.
pub fn add_schema_rule(table: impl Into<String>) -> AddSchemaRuleBuilder {
    AddSchemaRuleBuilder {
        table: table.into(),
        repo: "main".to_owned(),
        rule: None,
    }
}

/// Builder for [`AddSchemaRuleOp`].
pub struct AddSchemaRuleBuilder {
    table: String,
    repo: String,
    rule: Option<SchemaRule>,
}

impl AddSchemaRuleBuilder {
    /// Override the target repo (default `"main"`).
    pub fn repo(mut self, repo: impl Into<String>) -> Self {
        self.repo = repo.into();
        self
    }

    /// Set the rule to add/replace (a resolved DTO or a textual builder).
    pub fn rule(mut self, rule: impl Into<SchemaRule>) -> Self {
        self.rule = Some(rule.into());
        self
    }

    /// Finalize into a [`BatchOp`], lowering any textual rule through
    /// `scope`.
    ///
    /// Returns [`Err(BuilderError::MissingRule)`](BuilderError::MissingRule)
    /// if [`AddSchemaRuleBuilder::rule`] was never called, and
    /// [`BuilderError::Dictionary`] if a textual path is unresolved or `scope`
    /// declares a repository (use
    /// [`Batch::try_add_schema_rule`](crate::batch::Batch::try_add_schema_rule)).
    pub fn build(self, scope: &dyn FieldResolver) -> Result<BatchOp, BuilderError> {
        require_detached(scope)?;
        let rule = match self.rule.ok_or(BuilderError::MissingRule)? {
            SchemaRule::Dto(rule) => rule,
            SchemaRule::Textual(builder) => builder.build(scope)?,
        };
        Ok(BatchOp::AddSchemaRule(AddSchemaRuleOp {
            add_schema_rule: self.table,
            repo: self.repo,
            rule,
        }))
    }
}
