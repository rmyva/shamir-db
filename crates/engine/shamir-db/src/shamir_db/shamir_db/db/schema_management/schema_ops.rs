//! `ShamirDb` schema integration: validator compile/bind, activation and
//! boot-pass. Split from the former `schema_management.rs`.

use std::sync::Arc;

use crate::shamir_db::shamir_db::ShamirDb;
use crate::{DbError, DbResult};
use shamir_engine::repo::RepoWritePermit;
use shamir_engine::validator::schema::{FieldRule, SchemaValidator};
use shamir_engine::validator::{RecordValidator, ValidatorBinding, WriteOp};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use super::schema_rules::{
    parse_schema, schema_validator_name, SCHEMA_FIELD, SCHEMA_VALIDATOR_ID_FIELD,
    SCHEMA_VALIDATOR_PRIORITY,
};
use super::stored_literals::{null_member_paths, refused_rules};

/// How a declarative schema validator is bound to its table: every write op.
pub(super) fn schema_binding(validator_id: RecordId) -> ValidatorBinding {
    ValidatorBinding {
        validator_id,
        ops: vec![
            WriteOp::Insert,
            WriteOp::Update,
            WriteOp::Upsert,
            WriteOp::Delete,
        ]
        .into(),
        priority: SCHEMA_VALIDATOR_PRIORITY,
    }
}

// ── ShamirDb integration ────────────────────────────────────────────────

impl ShamirDb {
    /// Round 7 (G4): refuse schema activation on an IN-DOUBT table BEFORE any
    /// artifact is replaced — both activation entries swap the live artifact
    /// (`replace_artifact`) and only later bind it, whose bind refuses on the
    /// flag and restores, so a concurrent validated write could run against the
    /// not-yet-admitted artifact in between.
    ///
    /// No schema-activation barrier is taken for this one-shot read: the flag is
    /// only raised by that table's binding DDL under the same replication
    /// control, and `REMOVE SCHEMA RULE` takes no such barrier at all.
    fn refuse_schema_activation_in_doubt(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
    ) -> DbResult<()> {
        let in_doubt = self
            .get_db(db_name)
            .and_then(|db| db.get_repo(repo_name))
            .is_some_and(|repo| repo.table_validator_bindings_in_doubt(table_name));
        if in_doubt {
            return Err(crate::engine::table::TableManager::binding_in_doubt_error());
        }
        Ok(())
    }

    /// Compile and register a declarative schema validator for one table.
    ///
    /// Called from:
    /// - **boot-pass** (`boot_compile_schemas`) for tables with a persisted
    ///   `schema` + `schema_validator_id`.
    /// - **DDL** (`add_table_as` with schema, `set_table_schema`) for first
    ///   compile or ALTER.
    ///
    /// The validator is registered under `schema_validator_id` with
    /// `ArtifactKind::Declarative` and auto-bound to all write ops at
    /// priority 500.
    ///
    /// **Rollback symmetry (F-24, #817):** if this is a FRESH registration
    /// (not an ALTER's `replace_artifact`) and a LATER step in the same call
    /// (`get_table` / `add_validator_binding`) fails, the fresh registration
    /// is undone (`ValidatorRegistry::remove`) before returning `Err`, so no
    /// orphaned validator survives in the registry.
    ///
    /// **ALTER rollback symmetry (F-27b, #827):** an ALTER's
    /// `replace_artifact` swaps the LIVE compiled validator in place — the
    /// NEW rules start being enforced the instant the swap runs, before
    /// `activation_result` is even known. If a LATER step then fails, the
    /// OLD compiled artifact (captured just before the swap) is put straight
    /// back via a second `replace_artifact` call, so the registry's live
    /// artifact matches the catalogue's `rec_prev` rollback (still pointing
    /// at the SAME `schema_validator_id`, expecting the OLD rules to be
    /// live) — see the inline rationale.
    pub(crate) async fn compile_table_schema(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        schema_validator_id: RecordId,
        rules: Vec<FieldRule>,
    ) -> DbResult<()> {
        // Round 7 (G4): the artifact swap below must not run on a doubtful
        // table — see `refuse_schema_activation_in_doubt`.
        self.refuse_schema_activation_in_doubt(db_name, repo_name, table_name)?;
        let name = schema_validator_name(db_name, repo_name, table_name);
        // DDL path: the admitted twin rebuilds from `rules`, so clone here.
        let validator: Arc<dyn RecordValidator> = Arc::new(SchemaValidator::new(rules.clone()));

        // Pure registry reads — same classification as master: an ALTER
        // (`name` already registered) is detected before anything else.
        let freshly_registered = self.validators.id_for_name(&name).is_none();
        let prior_artifact: Option<Arc<dyn RecordValidator>> = if freshly_registered {
            None
        } else {
            self.validators.get_by_id(&schema_validator_id)
        };

        // ALTER branch: run the stale-name-collision check on the registry
        // BEFORE the repository lookup/admission. Master's observable order
        // surfaces the stale-collision error even when the repo under the
        // name cannot be resolved (ghost repo), and the collision check runs
        // on the registry only — it must not depend on the newly
        // admission-gated repo lookup. If admission subsequently fails, the
        // OLD artifact is restored below (F-27b restore-on-failure). The
        // FRESH branch registers only AFTER admission (see
        // `compile_table_schema_admitted`), preserving the
        // `compile_table_schema_waits_for_repository_write_admission`
        // guarantee that the registry is untouched while admission blocks.
        let mut alter_replaced = false;
        if !freshly_registered {
            let replaced = self
                .validators
                .replace_artifact(&schema_validator_id, validator.clone());
            if !replaced {
                return Err(DbError::Validation(format!(
                    "schema_validator_id {schema_validator_id} is not the id registered \
                     under name '{name}' (stale name collision) — refusing to activate"
                )));
            }
            alter_replaced = true;
        }

        let repo = self
            .get_db(db_name)
            .and_then(|db| db.get_repo(repo_name))
            .ok_or_else(|| {
                // ALTER path already swapped the NEW artifact in — put the
                // OLD one back before surfacing the lookup failure.
                if alter_replaced {
                    if let Some(old) = &prior_artifact {
                        self.validators
                            .replace_artifact(&schema_validator_id, old.clone());
                    }
                }
                DbError::NotFound(format!("Repository '{db_name}.{repo_name}' not found"))
            })?;
        let permit = repo.write_domain().admit().await.map_err(|e| {
            if alter_replaced {
                if let Some(old) = &prior_artifact {
                    self.validators
                        .replace_artifact(&schema_validator_id, old.clone());
                }
            }
            DbError::Internal(format!("repository write admission failed: {e}"))
        })?;
        let result = self
            .compile_table_schema_admitted(
                db_name,
                repo_name,
                table_name,
                schema_validator_id,
                rules,
                &permit,
            )
            .await;
        if result.is_err() {
            // Symmetric rollback for the steps THIS wrapper performed before
            // handing off: undo the fresh registration / restore the OLD
            // artifact. (`compile_table_schema_admitted` already rolled its
            // own registry steps back; the ALTER restore here replaces its
            // new-validator-for-new-validator no-op with the true OLD
            // artifact.)
            if freshly_registered {
                self.validators.remove(&schema_validator_id);
            } else if alter_replaced {
                if let Some(old) = &prior_artifact {
                    self.validators
                        .replace_artifact(&schema_validator_id, old.clone());
                }
            }
        }
        result
    }

    pub(crate) async fn compile_table_schema_admitted(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
        schema_validator_id: RecordId,
        rules: Vec<FieldRule>,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        // Round 7 (G4): the artifact swap below must not run on a doubtful
        // table — see `refuse_schema_activation_in_doubt`.
        self.refuse_schema_activation_in_doubt(db_name, repo_name, table_name)?;
        let name = schema_validator_name(db_name, repo_name, table_name);
        let validator: Arc<dyn RecordValidator> = Arc::new(SchemaValidator::new(rules));

        // F-24 (#817): track whether THIS call performed a FRESH registration
        // (the table's first-ever schema, or a boot-pass materialisation) vs
        // an ALTER's `replace_artifact` (a previously-active, still-valid
        // schema version whose validator already existed before this call).
        // Only a fresh registration is undone on later failure — see the
        // rollback at the bottom of this function.
        //
        // WHY the `replace_artifact` (ALTER) branch must NEVER be undone via
        // a bare `remove` here: it swaps an EXISTING, previously-working
        // validator's artifact in place, preserving its name + table bindings
        // (RCU). Rolling it back needs the OLD artifact restored (F-27b,
        // below), not a bare removal — `ValidatorRegistry::remove` would
        // instead DELETE the validator entirely, orphaning the unchanged
        // catalogue reference and breaking the previously-working schema.
        let freshly_registered = self.validators.id_for_name(&name).is_none();

        // F-27b (#827): capture the artifact that's about to be replaced, so
        // it can be put back if a later step fails — see the restore at the
        // bottom of this function. `None` when `freshly_registered` (nothing
        // to restore — the fresh-registration rollback removes instead).
        //
        // `prior_artifact` should only be `None` here if the registry's
        // name→id and id→artifact maps have desynced (a `name_to_id` entry
        // with no matching `by_id` entry) — `register` always inserts both
        // together, so this registry invariant should already prevent it.
        // If it ever happens there is simply nothing to restore; that's a
        // safe no-op, not a case worth inventing extra handling for.
        let prior_artifact: Option<Arc<dyn RecordValidator>> = if freshly_registered {
            None
        } else {
            self.validators.get_by_id(&schema_validator_id)
        };

        if freshly_registered {
            self.validators
                .register(schema_validator_id, &name, validator)
                .map_err(|e| DbError::Validation(e.to_string()))?;
        } else {
            // F-24 (#817) secondary hardening: `replace_artifact` returns
            // `false` (a silent no-op) when the passed `schema_validator_id`
            // is NOT the one registered under `name` — exactly the
            // stale-name-collision shape the escalation analysis hinged on
            // (a failed first-schema call orphaning a validator under `name`,
            // then a retry minting a NEW id and no-op'ing here). The primary
            // fix below (undoing fresh registrations on failure) already
            // eliminates the known path to such a collision; this assertion
            // makes any FUTURE path that could recreate one fail loudly
            // instead of leaving the catalogue pointing at an unregistered
            // validator id.
            let replaced = self
                .validators
                .replace_artifact(&schema_validator_id, validator);
            if !replaced {
                return Err(DbError::Validation(format!(
                    "schema_validator_id {schema_validator_id} is not the id registered \
                     under name '{name}' (stale name collision) — refusing to activate"
                )));
            }
        }

        // Activation: resolve the table, bind the validator to it, and record
        // the global `bound_in` reference. Captured as a single `Result` so a
        // failure in ANY later step can be unwound symmetrically below —
        // mirroring the catalogue-level `rec_prev` rollback the caller
        // (`admin_schema.rs`) performs on this function's `Err`.
        let activation_result: DbResult<()> = async {
            // Auto-bind to the table (idempotent — the table's info-twin
            // deduplicates by validator_id).
            let db = self
                .get_db(db_name)
                .ok_or_else(|| DbError::NotFound(format!("Database '{db_name}' not found")))?;
            let repo = db
                .get_repo(repo_name)
                .ok_or_else(|| DbError::NotFound(format!("Repository '{repo_name}' not found")))?;
            let table = repo.get_table_admitted(table_name, permit).await?;
            table
                .add_validator_binding_admitted(schema_binding(schema_validator_id), permit)
                .await?;

            // Track in the global registry's bound_in.
            let table_ref = Self::table_ref_str(db_name, repo_name, table_name);
            self.validators
                .add_binding(&schema_validator_id, &table_ref);
            Ok(())
        }
        .await;

        // F-24 (#817): if a FRESH registration succeeded above but a LATER
        // step (`get_table` / `add_validator_binding`) failed, undo exactly
        // that registration — restoring the registry to its pre-call state so
        // no orphan survives. Safe because `add_binding` (the LAST step above)
        // never ran before the failure, so the freshly-registered validator
        // was never bound to anything; `ValidatorRegistry::remove` does not
        // itself check binding state, but there is nothing to be bound here.
        //
        // F-27b (#827): if the ALTER branch's `replace_artifact` ran above but
        // a LATER step then failed, put the OLD compiled validator back —
        // symmetric with the catalogue's `rec_prev` rollback, which still
        // points at this same `schema_validator_id` expecting the OLD rules
        // to be what's live. Without this, the live registry would keep
        // enforcing the NEW (never-fully-activated) rules under an id the
        // catalogue believes still holds the OLD schema.
        if activation_result.is_err() {
            if freshly_registered {
                self.validators.remove(&schema_validator_id);
            } else if let Some(old) = prior_artifact {
                self.validators.replace_artifact(&schema_validator_id, old);
            }
        }

        // F-28 Step 4 (#831): invalidate the repo's cached reverse-FK map
        // NOW — after any F-27b restore-on-failure above has already
        // settled the live registry state, success or rollback. This
        // function is the SOLE place a table's validator bindings +
        // registry entry (what `TableManager::collect_fk_refs()` depends
        // on) change together, so it is the correct single hook point: the
        // cache's next rebuild (lazy, on the next delete/cascade's cache
        // miss) is guaranteed to observe whatever ACTUALLY ended up live,
        // never a stale pre-mutation or a never-fully-activated attempt.
        // Best-effort: an unresolvable repo (should not happen — this
        // function only runs for an already-known db/repo pair) just means
        // there is no cache to invalidate; never fails the DDL over it.
        if let Some(db) = self.get_db(db_name) {
            if let Some(repo) = db.get_repo(repo_name) {
                repo.fk_reverse_cache().invalidate();
            }
        }

        activation_result
    }

    /// Boot-pass: compile declarative schemas for all tables that have a
    /// persisted `schema` field.
    ///
    /// Called from `init()` after `load_validators()` (WASM validators) so
    /// declarative validators coexist with code validators.
    pub(crate) async fn boot_compile_schemas(&self, table_records: &[QueryValue]) -> DbResult<()> {
        for trec in table_records {
            // Skip tables without a schema.
            let schema_val = match trec.get(SCHEMA_FIELD) {
                Some(s) if !matches!(s, QueryValue::Null) => s,
                _ => continue,
            };

            let db_name = trec["db_name"].as_str().unwrap_or_default();
            let repo_name = trec["repo_name"].as_str().unwrap_or_default();
            let table_name = trec["table_name"].as_str().unwrap_or_default();

            // Recover the persisted schema_validator_id.
            let id = match trec.get(SCHEMA_VALIDATOR_ID_FIELD).and_then(|v| v.as_str()) {
                Some(id_str) => match id_str.parse::<RecordId>() {
                    Ok(rid) => rid,
                    Err(e) => {
                        log::warn!(
                            "shamir_db::boot_compile_schemas: table '{}/{}/{}' \
                             bad schema_validator_id '{}': {}",
                            db_name,
                            repo_name,
                            table_name,
                            id_str,
                            e
                        );
                        continue;
                    }
                },
                None => {
                    log::warn!(
                        "shamir_db::boot_compile_schemas: table '{}/{}/{}' has \
                         schema but no schema_validator_id — skipping",
                        db_name,
                        repo_name,
                        table_name,
                    );
                    continue;
                }
            };

            // Resolve the repo interner for de-interning path ids.
            let interner_mgr = match self.resolve_repo_interner(db_name, repo_name).await {
                Ok(i) => i,
                Err(e) => {
                    log::warn!(
                        "shamir_db::boot_compile_schemas: cannot resolve interner \
                         for '{}/{}': {} — skipping schema for '{}'",
                        db_name,
                        repo_name,
                        e,
                        table_name,
                    );
                    continue;
                }
            };
            let interner = match interner_mgr.get().await {
                Ok(i) => i,
                Err(e) => {
                    log::warn!(
                        "shamir_db::boot_compile_schemas: cannot load interner \
                         for '{}/{}': {} — skipping schema for '{}'",
                        db_name,
                        repo_name,
                        e,
                        table_name,
                    );
                    continue;
                }
            };

            for path in null_member_paths(schema_val, interner) {
                log::warn!(
                    "shamir_db::boot_compile_schemas: '{db_name}/{repo_name}/{table_name}' \
                     field '{path}': one_of holds null. An earlier version stored a map member \
                     as null; check the rule with get_table_schema and set it again if a map \
                     was meant."
                );
            }
            for (path, fault) in refused_rules(schema_val, interner) {
                log::warn!(
                    "shamir_db::boot_compile_schemas: '{db_name}/{repo_name}/{table_name}' \
                     field '{path}': {fault}. A rule like this is refused now; the stored one \
                     keeps working as before until it is set again."
                );
            }

            let rules = match parse_schema(schema_val, interner) {
                Ok(r) => r,
                Err(e) => {
                    log::warn!(
                        "shamir_db::boot_compile_schemas: failed to parse schema \
                         for '{}/{}/{}': {}",
                        db_name,
                        repo_name,
                        table_name,
                        e,
                    );
                    continue;
                }
            };

            if let Err(e) = self
                .compile_table_schema(db_name, repo_name, table_name, id, rules)
                .await
            {
                log::warn!(
                    "shamir_db::boot_compile_schemas: failed to compile schema \
                     for '{}/{}/{}': {}",
                    db_name,
                    repo_name,
                    table_name,
                    e,
                );
            }
        }
        Ok(())
    }

    /// Remove the declarative schema validator for a table (DROP cleanup).
    ///
    /// Called from `drop_table_cleaning_validators` when a table with a
    /// schema is dropped.  Removes the auto-binding and the registry entry
    /// so there is no id/name leak.
    pub(crate) fn drop_schema_validator(&self, db_name: &str, repo_name: &str, table_name: &str) {
        let name = schema_validator_name(db_name, repo_name, table_name);
        if let Some(id) = self.validators.id_for_name(&name) {
            // Remove bound_in tracking.
            let table_ref = Self::table_ref_str(db_name, repo_name, table_name);
            self.validators.remove_binding(&id, &table_ref);
            // Remove the validator itself.
            self.validators.remove(&id);
        }
    }

    /// Resolve the repo interner manager for a given db/repo pair.
    ///
    /// Used by `boot_compile_schemas` and DDL paths that need to
    /// de-intern schema path ids.
    pub(crate) async fn resolve_repo_interner(
        &self,
        db_name: &str,
        repo_name: &str,
    ) -> DbResult<shamir_engine::table::interner_manager::InternerManager> {
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;
        let repo = db
            .get_repo(repo_name)
            .ok_or_else(|| DbError::NotFound(format!("Repository '{}' not found", repo_name)))?;
        repo.repo_interner().await
    }
}

impl ShamirDb {
    /// Re-key the durable `bound_in` snapshots after a rename: `moved` gives a
    /// table ref's new spelling, `None` to keep it. The caller holds
    /// replication control. Every catalogue validator row is scanned, so
    /// pending rows (native artifacts no live registry entry names) are
    /// covered like live ones. Affected rows are updated in place with their
    /// resource meta preserved.
    pub(in crate::shamir_db) async fn rekey_validator_bound_in_catalogue(
        &self,
        moved: impl Fn(&str) -> Option<String>,
    ) -> DbResult<()> {
        let validators = self.system_store.load_validators().await?;
        for rec in validators {
            let Some(bound) = rec.get("bound_in").and_then(|v| v.as_array()) else {
                continue;
            };
            if !bound
                .iter()
                .any(|table| table.as_str().and_then(&moved).is_some())
            {
                continue;
            }
            let list: Vec<shamir_types::types::value::QueryValue> = bound
                .iter()
                .map(|table| {
                    table.as_str().and_then(&moved).map_or_else(
                        || table.clone(),
                        shamir_types::types::value::QueryValue::Str,
                    )
                })
                .collect();
            let mut new_rec = rec.clone();
            let rekeyed = if let shamir_types::types::value::QueryValue::Map(map) = &mut new_rec {
                map.insert(
                    "bound_in".to_string(),
                    shamir_types::types::value::QueryValue::List(list),
                );
                new_rec
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(String::from)
            } else {
                log::warn!(
                    "shamir_db::rekey_validator_bound_in_catalogue: validator record with \
                     stale bound_in is not a map (skipping)"
                );
                None
            };
            let Some(name) = rekeyed else { continue };
            let meta = crate::access::ResourceMeta::from_record(&rec);
            self.system_store
                .save_validator(&name, &new_rec, &meta)
                .await?;
        }
        Ok(())
    }
}
