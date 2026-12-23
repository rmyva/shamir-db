//! `GetTableSchema`: the stored rules of a table, under `Action::Read`.

use shamir_query_types::read::receipts::{SchemaGetReceipt, SchemaReceiptDto, TypedReplyDto};

use super::super::admin_dispatch::ShamirAdminExecutor;
use super::super::helpers::admin_typed_result;
use super::super::schema_codec::checked_catalogue_rules;
use super::super::scope_pin::NameHeld;
use super::admission::err_code;
use crate::access::{Action, ResourcePath};
use crate::query::admin::GetTableSchemaOp;
use crate::query::batch::BatchError;
use crate::query::read::QueryResult;
use crate::shamir_db::shamir_db::schema_management::{SCHEMA_FIELD, SCHEMA_VERSION_FIELD};

impl ShamirAdminExecutor {
    pub(in crate::shamir_db::execute) async fn handle_get_table_schema(
        &self,
        op: &GetTableSchemaOp,
    ) -> Result<QueryResult, BatchError> {
        let table = &op.get_table_schema;
        let repo = &op.repo;
        let db = &self.db_name;

        // Authz: Action::Read on the table (introspection). A denial here is
        // the fixed table-unavailable refusal: an existing-but-closed table
        // and an absent table must be indistinguishable to the caller.
        let held = NameHeld::observe(&self.actor, self.live_repo(repo), table);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(db.clone(), repo.clone(), table.clone()),
                Action::Read,
            )
            .await
            .map_err(|_| err_code("unknown_table", "table is unavailable"))?;

        let rec = self
            .shamir
            .system_store()
            .load_table_record(db, repo, table)
            .await
            .map_err(|e| err_code("internal_error", e.to_string()))?
            .ok_or_else(|| err_code("unknown_table", "table is unavailable"))?;

        let interner_mgr = self
            .shamir
            .resolve_repo_interner(db, repo)
            .await
            .map_err(|e| err_code("internal_error", e.to_string()))?;
        let interner = interner_mgr
            .get()
            .await
            .map_err(|e| err_code("internal_error", e.to_string()))?;

        // De-intern the catalogue schema into the wire DTO form (flat names).
        let schema_dto = checked_catalogue_rules(rec.get(SCHEMA_FIELD), interner)?;
        let schema_version = rec
            .get(SCHEMA_VERSION_FIELD)
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        // The row was read by name.
        held.require(self.live_repo(repo), table)?;
        // The ids above came from the live repo: it must be the declared one.
        self.pinned
            .require_live(self.shamir.get_db(db).as_ref(), repo)?;

        admin_typed_result(TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(
            SchemaGetReceipt {
                table: table.clone(),
                repo: repo.clone(),
                schema: schema_dto,
                schema_version: schema_version as u64,
            },
        )))
    }
}
