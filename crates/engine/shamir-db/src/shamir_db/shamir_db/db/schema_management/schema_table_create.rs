//! Creation of a table together with what must not be lost after it: its
//! declarative schema, its history retention.

use std::sync::Arc;

use shamir_engine::repo::{MvccRetention, RepoWritePermit};
use shamir_engine::validator::schema::{FieldRule, SchemaValidator};
use shamir_engine::validator::RecordValidator;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use super::schema_ops::schema_binding;
use super::schema_rules::{
    schema_validator_name, SCHEMA_FIELD, SCHEMA_VALIDATOR_ID_FIELD, SCHEMA_VERSION_FIELD,
};
use crate::access::{Actor, ResourceMeta};
use crate::engine::table::{table_store_names, TableConfig};
use crate::shamir_db::shamir_db::ShamirDb;
use crate::{DbError, DbResult};

/// The stored and compiled forms of a new table's rules.
pub(in crate::shamir_db) type NewTableSchema = (QueryValue, Vec<FieldRule>);

impl ShamirDb {
    /// Create a table whose catalogue row carries `schema`, keeping the history
    /// `retention` says. That one row is the commit point: the policy is stored
    /// before it, and the table is reachable only once the rules are bound and
    /// the row is durable.
    ///
    /// The caller holds replication control and `permit`, has found no table
    /// under the name and, with a schema, has persisted the repo interner.
    pub(in crate::shamir_db) async fn add_table_with_schema_admitted(
        &self,
        (db_name, repo_name, table_name): (&str, &str, &str),
        schema: Option<NewTableSchema>,
        retention: Option<MvccRetention>,
        actor: Actor,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        let repo = self
            .get_db(db_name)
            .and_then(|db| db.get_repo(repo_name))
            .ok_or_else(|| {
                DbError::NotFound(format!("Repository '{db_name}.{repo_name}' not found"))
            })?;
        repo.check_table_rename_fence(table_name)?;
        // The schema names interned paths and needs a binding in the table.
        let _change = schema
            .is_some()
            .then(|| self.hold_off_backup(&format!("schema of table '{table_name}'")))
            .transpose()?;
        let config = TableConfig::new(table_name).with_new_store_id();
        config.validate_store_name()?;
        // The stores are opened before the row is saved: a creation that fails
        // or is cancelled removes them.
        let stores = table_store_names(table_name, config.store_id.as_ref());
        let claim = self
            .release_table_stores(
                db_name,
                repo_name,
                &[stores.data, stores.info, stores.history],
            )
            .await?;

        // Task #2630: hold the ownership gate SHARED across the record build
        // and the owner-stamping catalogue save inside
        // `add_table_prepared_admitted` (a concurrent `drop user` holds it
        // EXCLUSIVE), re-validating that the owner principal still exists.
        // Rare admin/DDL op, never a per-record hot path.
        let _ownership_gate = self.ownership_gate().read().await;
        self.ensure_owner_alive(&actor).await?;
        let mut record = crate::shamir_db::SystemStore::table_record(
            db_name,
            repo_name,
            table_name,
            config.enable_indexes,
            config.store_id.as_ref(),
            &ResourceMeta::owned_enforced(actor),
        );
        let bound = match schema {
            Some((stored, rules)) => {
                let validator_id = RecordId::new();
                if let QueryValue::Map(map) = &mut record {
                    map.insert(SCHEMA_FIELD.to_string(), stored);
                    map.insert(
                        SCHEMA_VALIDATOR_ID_FIELD.to_string(),
                        QueryValue::Str(validator_id.to_string()),
                    );
                    map.insert(SCHEMA_VERSION_FIELD.to_string(), QueryValue::Int(1));
                }
                // No table bears the name, so a validator under it is a leftover.
                let name = schema_validator_name(db_name, repo_name, table_name);
                if let Some(leftover) = self.validators.id_for_name(&name) {
                    self.validators.remove(&leftover);
                }
                let validator: Arc<dyn RecordValidator> = Arc::new(SchemaValidator::new(rules));
                self.validators
                    .register(validator_id, &name, validator)
                    .map_err(|e| DbError::Validation(e.to_string()))?;
                Some(validator_id)
            }
            None => None,
        };

        let mut row_attempted = false;
        let attempted = &mut row_attempted;
        let row = &record;
        let created = repo
            .add_table_prepared_admitted(config, permit, move |table| async move {
                if let Some(validator_id) = bound {
                    table
                        .add_validator_binding_admitted(schema_binding(validator_id), permit)
                        .await?;
                }
                if let Some(policy) = retention {
                    table.set_retention_admitted(policy, permit).await?;
                }
                *attempted = true;
                self.system_store.save_table_meta(row).await
            })
            .await;
        if let Err(error) = created {
            if let Some(validator_id) = bound {
                self.validators.remove(&validator_id);
            }
            // A write that failed after its commit must not bring the table back.
            if row_attempted {
                if let Err(cleanup) = self
                    .system_store
                    .remove_table(db_name, repo_name, table_name)
                    .await
                {
                    log::warn!(
                        "create table '{db_name}/{repo_name}/{table_name}': removing the \
                         catalogue row after '{error}' failed: {cleanup}"
                    );
                }
            }
            return Err(error);
        }
        claim.keep().await;
        if let Some(validator_id) = bound {
            self.validators.add_binding(
                &validator_id,
                Self::table_ref_str(db_name, repo_name, table_name),
            );
        }
        // The live version store opened before the policy was stored.
        if let Some(policy) = retention {
            let table = repo.get_table_admitted(table_name, permit).await?;
            table.set_retention_admitted(policy, permit).await?;
        }
        Ok(())
    }
}
