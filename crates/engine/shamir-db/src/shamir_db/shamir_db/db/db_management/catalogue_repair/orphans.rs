//! Repository rows under a database the catalogue does not hold. A server
//! starts without opening them; the name stays theirs until an operator
//! restores the database, so no new database ever takes them over.

use crate::access::{Actor, ResourceMeta};
use crate::shamir_db::shamir_db::{
    database_name_case_duplicate, database_name_duplicate_refusal, database_name_refusal_rule,
    ShamirDb, SYSTEM_DB_NAME,
};
use crate::shamir_db::system_store::DatabaseIdentity;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

impl ShamirDb {
    /// `(database, repository)` of every repository row without its database.
    pub async fn held_out_repositories(&self) -> DbResult<Vec<(String, String)>> {
        let databases = self.system_store.load_databases().await?;
        let held = self
            .system_store
            .load_repositories()
            .await?
            .iter()
            .filter_map(|row| {
                let db = row.get("db_name").and_then(QueryValue::as_str)?;
                let repo = row.get("repo_name").and_then(QueryValue::as_str)?;
                let known = db == SYSTEM_DB_NAME
                    || databases
                        .iter()
                        .any(|row| row.get("name").and_then(QueryValue::as_str) == Some(db));
                (!known).then(|| (db.to_string(), repo.to_string()))
            })
            .collect();
        Ok(held)
    }

    /// Repository rows wait for database `name`.
    pub(in crate::shamir_db) async fn holds_database(&self, name: &str) -> DbResult<bool> {
        let held = self.held_out_repositories().await?;
        Ok(held.iter().any(|(db, _)| db.eq_ignore_ascii_case(name)))
    }

    /// Recreate the database record held repositories wait for, owned by the
    /// system: they open at the next start, to superusers until it is given
    /// an owner.
    pub async fn adopt_database(&self, name: &str) -> DbResult<()> {
        let _control = self.lock_replication_control().await;
        self.finish_renames().await?;
        let held = self.held_out_repositories().await?;
        if !held.iter().any(|(db, _)| db == name) {
            return Err(DbError::NotFound(format!(
                "no repository waits for a database '{name}'"
            )));
        }
        if let Some(rule) = database_name_refusal_rule(name) {
            return Err(DbError::Validation(format!(
                "database name '{name}' {rule}"
            )));
        }
        let databases = self.system_store.load_databases().await?;
        if let Some(existing) = database_name_case_duplicate(&databases, name) {
            return Err(database_name_duplicate_refusal(&existing));
        }
        let mut fields = shamir_types::types::common::new_map();
        fields.insert("name".to_string(), QueryValue::Str(name.to_string()));
        fields.insert(
            "identity".to_string(),
            QueryValue::Str(DatabaseIdentity::new().to_string()),
        );
        self.system_store
            .save_database(
                name,
                &QueryValue::Map(fields),
                &ResourceMeta::owned_enforced(Actor::System),
            )
            .await
    }
}
