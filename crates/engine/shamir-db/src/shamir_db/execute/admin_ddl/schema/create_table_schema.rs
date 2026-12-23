//! The schema given to `create_table`: the checks of `set_table_schema` for a
//! table that does not exist yet, then the creation of both together.

use shamir_engine::validator::schema::FieldRule;

use crate::engine::repo::MvccRetention;
use crate::query::admin::{FieldRuleDto, NumDto};
use crate::query::batch::BatchError;
use crate::shamir_db::shamir_db::schema_management::parse_schema;
use crate::types::value::QueryValue;

use super::super::admin_dispatch::ShamirAdminExecutor;
use super::super::schema_codec::{serialise_refusal, serialise_rules};
use super::admission::{err_code, schema_repo_permit};
use super::{
    validate_fk_indexes, validate_nested_path_transforms, validate_no_self_referential_cascade,
};

impl ShamirAdminExecutor {
    /// The refusals of a rule set that the rules alone decide; a migration plan
    /// asks them before anything is journaled.
    pub(in crate::shamir_db::execute) fn check_rule_shapes(
        rules: &[FieldRuleDto],
    ) -> Result<(), BatchError> {
        validate_nested_path_transforms(rules)?;
        let nan = |bound: &Option<NumDto>| matches!(bound, Some(NumDto::F64(f)) if f.is_nan());
        match rules
            .iter()
            .find(|rule| nan(&rule.constraints.min) || nan(&rule.constraints.max))
        {
            Some(rule) => Err(err_code(
                "bad_schema",
                format!("min/max on {:?}: NaN bounds nothing", rule.path),
            )),
            None => Ok(()),
        }
    }

    /// The stored and compiled forms of `rules` in `repo`, as the handlers
    /// make them before they store anything.
    pub(in crate::shamir_db::execute) async fn parsed_rules(
        &self,
        repo: &str,
        rules: &[FieldRuleDto],
    ) -> Result<(QueryValue, Vec<FieldRule>), BatchError> {
        let interner_mgr = self
            .shamir
            .resolve_repo_interner(&self.db_name, repo)
            .await
            .map_err(|e| err_code("internal_error", e.to_string()))?;
        let interner = interner_mgr
            .get()
            .await
            .map_err(|e| err_code("internal_error", e.to_string()))?;
        let schema = serialise_rules(rules, interner).map_err(serialise_refusal)?;
        let compiled = parse_schema(&schema, interner)
            .map_err(|e: shamir_storage::error::DbError| err_code("bad_schema", e.to_string()))?;
        Ok((schema, compiled))
    }

    /// The checks of a new table's rules that change nothing and look at no
    /// other table, and the stored and compiled forms of the rules. A new
    /// table has no index, so `unique` and a self reference are refused; it is
    /// empty, so every rule is keyset-safe.
    pub(in crate::shamir_db::execute) async fn check_new_table_schema(
        &self,
        repo: &str,
        table: &str,
        rules: &[FieldRuleDto],
    ) -> Result<(QueryValue, Vec<FieldRule>), BatchError> {
        validate_no_self_referential_cascade(table, rules)?;
        Self::check_rule_shapes(rules)?;
        self.check_rule_constraints(repo, rules).await?;
        for rule in rules {
            if rule.constraints.unique == Some(true) {
                return Err(err_code(
                    "unique_requires_index",
                    format!(
                        "unique on {:?}: a new table has no index; create the table and the \
                         index, then add the rule",
                        rule.path
                    ),
                ));
            }
            let fk = rule.constraints.foreign_key.as_ref();
            if fk.is_some_and(|fk| fk.ref_table == table) {
                return Err(err_code(
                    "fk_requires_index",
                    format!(
                        "foreign_key on {:?}: a new table has no index; create the table and \
                         the index, then add the rule",
                        rule.path
                    ),
                ));
            }
        }
        let stamped: Vec<FieldRuleDto> = rules
            .iter()
            .map(|rule| FieldRuleDto {
                keyset_safe: true,
                ..rule.clone()
            })
            .collect();
        self.parsed_rules(repo, &stamped).await
    }

    /// Create an absent table with its `rules` and `retention`, all or
    /// nothing. The caller holds replication control and has authorized the
    /// creation; its author owns the table and so may manage it.
    pub(in crate::shamir_db::execute) async fn create_table_with_schema(
        &self,
        repo: &str,
        table: &str,
        rules: &[FieldRuleDto],
        retention: Option<MvccRetention>,
    ) -> Result<(), BatchError> {
        let db = self.db_name.as_str();
        // The rule paths are ids of the dictionary the request declared.
        self.pinned
            .require_live(self.shamir.get_db(db).as_ref(), repo)?;
        let permit = schema_repo_permit(&self.shamir, db, repo).await?;
        let schema = if rules.is_empty() {
            None
        } else {
            let schema = self.check_new_table_schema(repo, table, rules).await?;
            validate_fk_indexes(self, &permit, repo, rules).await?;
            // The ids in the catalogue row must survive a restart.
            self.shamir
                .resolve_repo_interner(db, repo)
                .await
                .map_err(|e| err_code("internal_error", e.to_string()))?
                .persist()
                .await
                .map_err(|e| err_code("internal_error", e.to_string()))?;
            Some(schema)
        };
        self.shamir
            .add_table_with_schema_admitted(
                (db, repo, table),
                schema,
                retention,
                self.actor.clone(),
                &permit,
            )
            .await
            .map_err(|e| err_code(e.code().unwrap_or("internal_error"), e.to_string()))
    }
}
