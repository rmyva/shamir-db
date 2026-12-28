use crate::access::{Action, Actor, ResourcePath};
use crate::shamir_db::shamir_db::{ArtifactKind, ShamirDb};
use crate::{DbError, DbResult};
use shamir_engine::function::TierMode;

use super::super::boot::{decode_stored_bytes, stored_optimize, verify_stored_hash, HashVerdict};
use super::super::types::{FunctionDescription, FunctionState};

impl ShamirDb {
    /// Describe a function as the system actor.
    pub async fn describe_function(&self, name: &str) -> DbResult<FunctionDescription> {
        self.describe_function_as(name, Actor::System).await
    }

    /// Introspect a function. Authorization precedes any existence probe.
    pub async fn describe_function_as(
        &self,
        name: &str,
        actor: Actor,
    ) -> DbResult<FunctionDescription> {
        let path = ResourcePath::Function {
            name: name.to_string(),
        };
        self.authorize_access(&actor, &path, Action::Read)
            .await
            .map_err(|e| DbError::Function(e.to_string()))?;
        let missing = || DbError::NotFound(format!("function '{name}' not found"));
        let binding = self.functions.capture(name).ok_or_else(missing)?;
        let row = self.system_store.load_function(name).await?;
        if let Some(record) = &row {
            self.authorize_function_row(&actor, &path, Action::Read, record)
                .await?;
        } else if binding.artifact_id().is_some()
            || self.function_meta.contains_key(name)
            || self.function_state.contains_key(name)
            || self.function_ddl_locks.is_active(name)
        {
            // Legacy boot entries have maps but no id. Manually persisted
            // natives have neither, but rename/drop still owns the name.
            return Err(missing());
        }
        let row = row.filter(|r| ArtifactKind::from_record(r) != ArtifactKind::Native);
        let state = if row.is_some() {
            self.function_state
                .get(name)
                .map(|s| s.value().clone())
                .unwrap_or(FunctionState::Loaded)
        } else {
            FunctionState::Loaded
        };

        // Discard the name-keyed state if the binding moved during the read.
        if !self
            .functions
            .capture(name)
            .is_some_and(|live| live.same_as(&binding))
        {
            return Err(missing());
        }

        let Some(row) = row else {
            return Ok(FunctionDescription {
                name: name.to_string(),
                lang: "native".to_string(),
                lang_version: None,
                origin_claim: None,
                abi_version: None,
                hash: None,
                byte_size: None,
                optimize: TierMode::Auto,
                tier_report: binding.tier_report(),
                state,
            });
        };

        let bytes = decode_stored_bytes(&row).and_then(Result::ok);
        let hash = match row["module_hash"].as_str() {
            Some(h) => Some(h.to_string()),
            None => bytes
                .as_deref()
                .and_then(|b| match verify_stored_hash(&row, b) {
                    HashVerdict::Match(h) => Some(h.to_hex()),
                    _ => None,
                }),
        };
        Ok(FunctionDescription {
            name: name.to_string(),
            lang: row["lang"].as_str().unwrap_or("wasm").to_string(),
            // Rows compiled before the language version was recorded have no
            // field; reading them stays possible and reports `None`.
            lang_version: row["lang_version"]
                .as_i64()
                .and_then(|v| u32::try_from(v).ok()),
            origin_claim: row["origin"].as_str().map(str::to_string),
            abi_version: row["abi"].as_i64().and_then(|a| u32::try_from(a).ok()),
            hash,
            byte_size: bytes.as_ref().map(Vec::len),
            optimize: stored_optimize(&row),
            tier_report: binding.tier_report(),
            state,
        })
    }
}
