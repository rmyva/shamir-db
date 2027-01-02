use base64::Engine;
use shamir_collections::TFxSet;
use shamir_types::core::own_frame::on_heap;
use std::sync::Arc;

use crate::access::{Action, Actor, ResourceMeta, ResourcePath};
use crate::shamir_db::system_store::DatabaseIdentity;
use crate::{DbError, DbResult};
use shamir_engine::function::{
    AdmissionPolicy, BatchContext, CreateFunctionOptions, FnAdapter, FnBatch, FnCtx, FunctionError,
    FunctionMeta, FunctionRegistry, GlobalVars, Params, ShamirFunction, WasmFunction, WasmLimits,
};
use shamir_types::types::value::QueryValue;

use super::super::super::{ArtifactKind, FunctionSource, ShamirDb};
use super::super::db_gateway::InvokeFailure;
use super::artifact::{fresh_artifact_id, ARTIFACT_ID_FIELD, HOME_DB_FIELD, WRITTEN_BY_FIELD};
use super::types::{optimize_name, FunctionState};
#[cfg(test)]
use crate::shamir_db::shamir_db::core::FunctionDdlHookPoint;

impl ShamirDb {
    // ========================================================================
    // Function lifecycle API (slice 4)
    // ========================================================================

    /// Access the live function registry.
    ///
    /// Built-in functions (e.g. `argon2id`) live in the registry but are NOT
    /// persisted in the durable catalogue. Calling `drop_function` on a
    /// builtin removes it from the live registry only; it will not
    /// resurrect on restart (the next `init` calls `with_builtins()` and
    /// re-registers it). This is acceptable — builtins are an
    /// implementation detail, not user-managed functions.
    pub fn functions(&self) -> &Arc<FunctionRegistry> {
        &self.functions
    }

    /// Register a native (in-process) procedural function by closure.
    ///
    /// This registers the closure only in the live [`FunctionRegistry`]; it
    /// does not write a catalogue row and is lost on restart. Database-facade
    /// invocation requires a persisted native catalogue row (unless the
    /// function is a database builtin). Raw registry replacement remains a
    /// trusted host operation. To persist a native function, write a
    /// `kind = Native` row manually (see Deliverable 3 for the validator
    /// analogue).
    ///
    /// `replace` controls overwrite semantics: `false` errors on name
    /// collision, `true` silently overwrites.
    pub fn register_fn<F, Fut>(&self, name: &str, replace: bool, f: F) -> DbResult<()>
    where
        F: Fn(&FnCtx, &FnBatch, &Params) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<QueryValue, FunctionError>> + Send + 'static,
    {
        let adapter = Arc::new(FnAdapter(f)) as Arc<dyn ShamirFunction>;
        if replace {
            self.functions.replace(name, adapter);
            Ok(())
        } else {
            self.functions
                .register(name, adapter)
                .map_err(|e| DbError::Function(e.to_string()))
        }
    }

    /// Register a WASM function from pre-compiled binary bytes.
    ///
    /// If `replace` is false and a function with the same name already exists
    /// (either a builtin or a previously registered function), returns
    /// [`DbError::Function`].
    pub async fn create_function_from_wasm(
        &self,
        name: &str,
        wasm: &[u8],
        replace: bool,
    ) -> DbResult<()> {
        self.create_function_from_wasm_as(name, wasm, replace, Actor::System)
            .await
    }

    /// Like [`create_function_from_wasm`] but with an explicit [`Actor`].
    pub async fn create_function_from_wasm_as(
        &self,
        name: &str,
        wasm: &[u8],
        replace: bool,
        actor: Actor,
    ) -> DbResult<()> {
        let opts = CreateFunctionOptions {
            replace,
            ..CreateFunctionOptions::default()
        };
        self.create_function_with_opts_as(name, FunctionSource::Wasm(wasm), opts, actor)
            .await
    }

    /// Compile a Rust source string to WASM and register the function.
    ///
    /// Returns [`DbError::Function`] with a toolchain message if cargo or the
    /// `wasm32-unknown-unknown` target is not installed.
    pub async fn create_function_from_source(
        &self,
        name: &str,
        source: &str,
        replace: bool,
    ) -> DbResult<()> {
        self.create_function_from_source_as(name, source, replace, Actor::System)
            .await
    }

    /// Like [`create_function_from_source`] but with an explicit [`Actor`].
    pub async fn create_function_from_source_as(
        &self,
        name: &str,
        source: &str,
        replace: bool,
        actor: Actor,
    ) -> DbResult<()> {
        let opts = CreateFunctionOptions {
            replace,
            ..CreateFunctionOptions::default()
        };
        self.create_function_with_opts_as(name, FunctionSource::Source(source), opts, actor)
            .await
    }

    /// Canonical function creation with full options (slice 9).
    ///
    /// `source_or_wasm` is either a pre-compiled binary or Rust source.
    /// `opts` carries replace, visibility, security, and secret_grants.
    pub async fn create_function_with_opts(
        &self,
        name: &str,
        source: FunctionSource<'_>,
        opts: CreateFunctionOptions,
    ) -> DbResult<()> {
        self.create_function_with_opts_as(name, source, opts, Actor::System)
            .await
    }

    /// `replace` only replaces a persisted function after target Write authorization,
    /// retaining its ResourceMeta. Live-only names (including builtins) cannot be
    /// replaced through durable creation, which prevents restart divergence.
    pub async fn create_function_with_opts_as(
        &self,
        name: &str,
        source: FunctionSource<'_>,
        opts: CreateFunctionOptions,
        actor: Actor,
    ) -> DbResult<()> {
        self.create_function_written_for(name, source, opts, actor, None)
            .await
    }

    pub(super) fn validate_function_name(name: &str) -> Result<(), DbError> {
        if name.len() > 512 {
            return Err(DbError::Function(format!(
                "invalid function name '{name}': name exceeds 512 characters"
            )));
        }
        for part in name.split('/') {
            if part.is_empty() {
                return Err(DbError::Function(format!(
                    "invalid function name '{name}': empty path component"
                )));
            }
            if part == "." || part == ".." {
                return Err(DbError::Function(format!(
                    "invalid function name '{name}': path component must not be '.' or '..'"
                )));
            }
            if part.len() > 128 {
                return Err(DbError::Function(format!(
                    "invalid function name '{name}': path component exceeds 128 characters"
                )));
            }
            if !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(DbError::Function(format!(
                    "invalid function name '{name}': path component contains an invalid character"
                )));
            }
        }
        Ok(())
    }

    /// [`Self::create_function_with_opts_as`] for a function written for the
    /// database `home`: run as its owner, it runs nowhere else. A replacement
    /// without `home` keeps the one the row has.
    pub(in crate::shamir_db) async fn create_function_written_for(
        &self,
        name: &str,
        source: FunctionSource<'_>,
        opts: CreateFunctionOptions,
        actor: Actor,
        home: Option<DatabaseIdentity>,
    ) -> DbResult<()> {
        Self::validate_function_name(name)?;
        self.authorize_access(&actor, &ResourcePath::FunctionNamespace, Action::Create)
            .await
            .map_err(|e| DbError::Function(e.to_string()))?;
        self.authorize_function_folder_create(&actor, name).await?;
        // `secret_grants` names OS-seeded process environment variables
        // (`GlobalVars::seed_env`) — a resource class the creator has NO
        // defined rights over at all (there is no "which secrets can this
        // actor grant" concept anywhere in this codebase yet). Without this
        // gate, any actor holding bare `Create` on `FunctionNamespace` could
        // request `secret_grants: ["ADMIN_DB_PASSWORD"]` on their own new
        // function and exfiltrate host secrets by calling it. Deliberately
        // admin-only (`Manage(Root)`) pending a real secrets-ACL — do not
        // invent a finer-grained check that doesn't actually exist (task
        // #554, per the signed-off design in
        // `docs/dev-artifacts/design/root-user-group-dac-posture-550-decision.md` §3).
        if !opts.secret_grants.is_empty() {
            self.authorize_access(&actor, &ResourcePath::Root, Action::Manage)
                .await
                .map_err(|e| DbError::Function(e.to_string()))?;
        }
        // `ready` is Some for shamir sources: the service already built and
        // gate-checked the function, so rebuild from bytes would compile
        // twice under two gate acquisitions.
        let (wasm, lang_tag, lang_version, source_str, ready, call_signature) =
            on_heap(|| self.materialize_function_source(source, &actor, opts.optimize)).await?;
        let (wf, report) = match ready {
            Some((wf, report)) => (wf, report),
            None => on_heap(|| {
                WasmFunction::from_binary_admitted_blocking(
                    self.wasm_engine.clone(),
                    &wasm,
                    WasmLimits::default(),
                    opts.optimize,
                    AdmissionPolicy::Admission(*self.wasm_engine.admission_limits()),
                )
            })
            .await
            .map_err(|e| DbError::Function(e.to_string()))?,
        };

        let wasm_b64 = base64::engine::general_purpose::STANDARD.encode(&wasm);

        let function_ddl_guard = self.function_ddl_locks.lock(name).await;
        if !opts.replace
            && (self.functions.contains(name)
                || self.system_store.load_function(name).await?.is_some())
        {
            return Err(DbError::Function(format!(
                "function '{}' already exists",
                name
            )));
        }

        let meta = FunctionMeta::new(
            opts.visibility,
            opts.security,
            opts.secret_grants.clone(),
            opts.net_grants.clone(),
        );

        // Legacy informational metadata, not a replacement counter.
        let version = 1u64;
        let mut m = shamir_types::types::common::new_map();
        m.insert(
            "name".to_string(),
            shamir_types::types::value::QueryValue::Str(name.to_string()),
        );
        m.insert(
            "wasm_b64".to_string(),
            shamir_types::types::value::QueryValue::Str(wasm_b64),
        );
        m.insert(
            "module_hash".to_string(),
            shamir_types::types::value::QueryValue::Str(report.hash.to_hex()),
        );
        m.insert(
            "abi".to_string(),
            shamir_types::types::value::QueryValue::Int(report.abi_version as i64),
        );
        if let Some(origin) = report.origin_claim {
            m.insert(
                "origin".to_string(),
                shamir_types::types::value::QueryValue::Str(origin),
            );
        }
        m.insert(
            "optimize".to_string(),
            shamir_types::types::value::QueryValue::Str(optimize_name(opts.optimize).to_string()),
        );
        m.insert(
            "lang".to_string(),
            shamir_types::types::value::QueryValue::Str(lang_tag.to_string()),
        );
        if let Some(lang_version) = lang_version {
            m.insert(
                "lang_version".to_string(),
                shamir_types::types::value::QueryValue::Int(lang_version as i64),
            );
        }
        m.insert(
            "source".to_string(),
            match source_str {
                Some(s) => shamir_types::types::value::QueryValue::Str(s),
                None => shamir_types::types::value::QueryValue::Null,
            },
        );
        m.insert(
            "version".to_string(),
            shamir_types::types::value::QueryValue::Int(version as i64),
        );
        // Phase 0 parity plumbing: tag the artifact origin. Today every row
        // persisted here is WASM; later phases introduce `Native` rows. The
        // field defaults to `Wasm` on read for any pre-existing row without
        // it (see `ArtifactKind::from_record`), so this is a no-op for
        // behaviour — purely additive catalogue metadata.
        m.insert(
            super::super::super::KIND_FIELD.to_string(),
            ArtifactKind::Wasm.as_query_value(),
        );
        if let Some(home) = home {
            m.insert(HOME_DB_FIELD.to_string(), QueryValue::Str(home.to_string()));
        }
        m.insert(
            WRITTEN_BY_FIELD.to_string(),
            QueryValue::Int(actor.to_owner_id() as i64),
        );
        let mut record = shamir_types::types::value::QueryValue::Map(m);
        let artifact_id = fresh_artifact_id();
        if let QueryValue::Map(ref mut fields) = record {
            fields.insert(
                ARTIFACT_ID_FIELD.to_string(),
                QueryValue::Str(artifact_id.clone()),
            );
            if let Some(signature) = call_signature {
                fields.insert("call_signature".to_string(), QueryValue::Bin(signature));
            }
        }
        // Namespace Create permits new names only. Replacing an existing
        // persisted function requires Function Write and retains ACL metadata.
        // Authorization, the live-only guard and the `home` merge happen here,
        // before the write task is spawned.
        meta.inject_into(&mut record);
        let (save_meta, stamps_new_owner) = if opts.replace {
            let existing_record = self.system_store.load_function(name).await?;
            if self.functions.contains(name) && existing_record.is_none() {
                return Err(DbError::Function(format!(
                    "cannot replace live-only function '{}'",
                    name
                )));
            }
            match existing_record {
                Some(existing) => {
                    self.authorize_function_replacement(&actor, name, &existing, opts.security)
                        .await?;
                    if home.is_none() {
                        if let (QueryValue::Map(fields), Some(kept)) =
                            (&mut record, existing.get(HOME_DB_FIELD))
                        {
                            fields.insert(HOME_DB_FIELD.to_string(), kept.clone());
                        }
                    }
                    // Replaces keep the existing meta: no NEW ownership is
                    // stamped, so no ownership-gate re-validation is needed.
                    (ResourceMeta::from_record(&existing), false)
                }
                None => (ResourceMeta::owned_enforced(actor.clone()), true),
            }
        } else {
            (ResourceMeta::owned_enforced(actor.clone()), true)
        };

        // #2639: the DDL guard must serialise the whole write tail even when
        // the caller task is cancelled. `mutate_function` spawns an awaited
        // catalogue writer while the caller still owns the guards; aborting
        // the caller would drop the guard and let a concurrent DDL op split
        // the create/replace. The guard therefore moves into an awaited task
        // owning the single catalogue save through registry and metadata.
        let db = self.clone();
        let name = name.to_string();
        let function_ddl_guard = function_ddl_guard.into_owned();
        tokio::spawn(async move {
            let _function_ddl_guard = function_ddl_guard;
            let db = &db;
            let name: &str = &name;
            let actor: &Actor = &actor;
            // Task #2630: hold the ownership gate SHARED across the
            // owner-stamping save (a concurrent `drop user` holds it
            // EXCLUSIVE), re-validating that the owner principal still
            // exists. Acquired INSIDE the spawned task so the guard can
            // live in this `'static` future, and bound as an `Option`
            // (not inside an `if`) so it is held THROUGH `save_function`
            // below, not released before the catalogue row is written.
            let ownership_guard = if stamps_new_owner {
                let guard = db.ownership_gate().read().await;
                db.ensure_owner_alive(actor).await?;
                Some(guard)
            } else {
                None
            };
            db.system_store
                .save_function(name, &record, &save_meta)
                .await?;
            drop(ownership_guard);

            #[cfg(test)]
            db.function_ddl_test_hook(FunctionDdlHookPoint::ReplaceAfterRowSaveBeforeRegistryWrite)
                .await;

            if opts.replace {
                db.functions
                    .replace_with_artifact_id(name, Arc::new(wf), Some(artifact_id));
            } else {
                db.functions
                    .register_with_artifact_id(name, Arc::new(wf), Some(artifact_id))
                    .map_err(|e| DbError::Function(e.to_string()))?;
            }

            // Populate in-memory metadata.
            let _ = db.function_meta.insert(name.to_string(), meta);
            let _ = db
                .function_state
                .insert(name.to_string(), FunctionState::Loaded);
            Ok::<(), DbError>(())
        })
        .await
        .map_err(|error| DbError::Internal(format!("function catalogue writer: {error}")))??;
        Ok(())
    }

    /// Drop a function by name. Returns `true` if it existed.
    ///
    /// For built-in functions (not in the durable catalogue), this only
    /// removes from the live registry. For user functions, both the durable
    /// record and the live entry are removed.
    pub async fn drop_function(&self, name: &str) -> DbResult<bool> {
        self.drop_function_as(name, Actor::System).await
    }

    /// Like [`drop_function`] but with an explicit [`Actor`].
    pub async fn drop_function_as(&self, name: &str, actor: Actor) -> DbResult<bool> {
        self.authorize_access(
            &actor,
            &ResourcePath::Function {
                name: name.to_string(),
            },
            Action::Delete,
        )
        .await
        .map_err(|e| DbError::Function(e.to_string()))?;
        let _function_ddl_guard = self.function_ddl_locks.lock(name).await;
        let current_record = self.system_store.load_function(name).await?;
        self.authorize_function_row_action(&actor, name, current_record.as_ref(), Action::Delete)
            .await
            .map_err(|error| DbError::Function(error.to_string()))?;
        // Durable removal FIRST (RV-DB-6540DC7B): a persistence error on
        // this PREWRITE delete propagates and leaves the live binding
        // intact, so a retry still sees the artifact. (A remove that
        // commits and then fails at flush can also surface here; no
        // restart-visibility guarantee is claimed for that case.) Builtins
        // have no durable row — the delete matches nothing and succeeds
        // idempotently.
        // Durable catalogue-only entries count as existent even when no live
        // artifact was materialized (for example persisted native functions).
        let existed = current_record.is_some();
        self.system_store.remove_function(name).await?;
        let live_existed = self.functions.remove(name);
        let _ = self.function_meta.remove(name);
        let _ = self.function_state.remove(name);
        Ok(existed || live_existed)
    }

    /// Rename a function. The underlying WASM module is not recompiled.
    ///
    /// Fails if `from` does not exist or `to` is already taken.
    pub async fn rename_function(&self, from: &str, to: &str) -> DbResult<()> {
        self.rename_function_as(from, to, Actor::System).await
    }

    /// Like [`rename_function`] but with an explicit [`Actor`].
    pub async fn rename_function_as(&self, from: &str, to: &str, actor: Actor) -> DbResult<()> {
        self.authorize_access(
            &actor,
            &ResourcePath::Function {
                name: from.to_string(),
            },
            Action::Write,
        )
        .await
        .map_err(|e| DbError::Function(e.to_string()))?;
        self.authorize_access(&actor, &ResourcePath::FunctionNamespace, Action::Create)
            .await
            .map_err(|e| DbError::Function(e.to_string()))?;
        self.authorize_function_folder_create(&actor, to).await?;
        let (from_guard, to_guard) = self.function_ddl_locks.lock_pair(from, to).await;
        // #2639: the guards move owned into the awaited writer task spanning
        // the catalogue writes, compensation and registry/metadata moves.
        self.rename_function_catalogue_first(
            from,
            to,
            &actor,
            (
                from_guard.into_owned(),
                to_guard.map(|guard| guard.into_owned()),
            ),
        )
        .await
    }

    /// List all registered function names (sorted alphabetically).
    ///
    /// Includes builtins (e.g. `argon2id`) since they live in the live
    /// registry.
    pub async fn list_functions(&self) -> DbResult<Vec<String>> {
        let mut names = self.functions.list();
        names.sort();
        Ok(names)
    }

    /// List all registered functions as `(name, kind)` pairs (sorted by name).
    ///
    /// The `kind` is resolved per-name against the persisted catalogue record:
    /// a function whose catalogue row carries `kind = Native` reports
    /// [`ArtifactKind::Native`]; everything else (including builtins, which
    /// have no catalogue row) reports [`ArtifactKind::Wasm`]. Builtins default
    /// to `Wasm` because they are in-process Rust types that bypass the
    /// catalogue — the historical default for any row without an explicit
    /// `kind` field (see [`ArtifactKind::from_record`]).
    ///
    /// This is the introspection accessor behind the `list functions` wire
    /// surface; the catalogue is the source of truth for `kind`.
    pub async fn list_functions_with_kind(&self) -> DbResult<Vec<(String, ArtifactKind)>> {
        let mut names = self.functions.list();
        names.sort();
        // Resolve kinds from one catalogue read, avoiding one filtered scan
        // per live function. The listing is O(N + M) for N live functions and
        // M catalogue records.
        let catalogue = self.system_store.load_function_services().await?;
        let mut kinds = shamir_types::types::common::new_map();
        for record in &catalogue {
            if let Some(name) = record.get("name").and_then(|value| value.as_str()) {
                kinds
                    .entry(name.to_string())
                    .or_insert_with(|| ArtifactKind::from_record(record));
            }
        }
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            let kind = kinds.get(&name).copied().unwrap_or(ArtifactKind::Wasm);
            out.push((name, kind));
        }
        Ok(out)
    }

    /// Look up a function's in-memory metadata.
    ///
    /// Returns `None` for builtins (they have no catalogue entry).
    pub fn function_meta(&self, name: &str) -> Option<FunctionMeta> {
        self.function_meta.get(name).map(|r| r.value().clone())
    }

    // ========================================================================
    // Function folder lifecycle API (#118)
    // ========================================================================

    /// Create a function folder with `mkdir -p` semantics.
    ///
    /// For each prefix of `path_segments` that does not already have a
    /// persisted record, a new folder record is created with `actor` as
    /// owner. Existing folders are not overwritten.
    ///
    /// Returns the list of newly created path keys (slash-joined).
    pub async fn create_function_folder_as(
        &self,
        path_segments: &[String],
        actor: Actor,
    ) -> DbResult<Vec<String>> {
        let mut created = Vec::new();
        for i in 1..=path_segments.len() {
            let prefix = &path_segments[..i];
            let path_key = prefix.join("/");
            // Check if already exists.
            let existing = self.system_store.load_function_folder(&path_key).await?;
            if existing.is_some() {
                continue;
            }
            let segments_list: Vec<shamir_types::types::value::QueryValue> = prefix
                .iter()
                .map(|s| shamir_types::types::value::QueryValue::Str(s.clone()))
                .collect();
            let mut m = shamir_types::types::common::new_map();
            m.insert(
                "path".to_string(),
                shamir_types::types::value::QueryValue::Str(path_key.clone()),
            );
            m.insert(
                "segments".to_string(),
                shamir_types::types::value::QueryValue::List(segments_list),
            );
            let record = shamir_types::types::value::QueryValue::Map(m);
            // Task #2630: this arm stamps a NEW owner (`existing.is_some()`
            // arm above already `continue`d), so hold the ownership gate
            // SHARED across the owner-stamping save (a concurrent
            // `drop user` holds it EXCLUSIVE), re-validating that the owner
            // principal still exists. Rare admin/DDL op, never a per-record
            // hot path. Scoped to the iteration, dropped before the next
            // folder prefix.
            let _ownership_gate = self.ownership_gate().read().await;
            self.ensure_owner_alive(&actor).await?;
            self.system_store
                .save_function_folder(
                    &path_key,
                    &record,
                    &ResourceMeta::owned_enforced(actor.clone()),
                )
                .await?;
            created.push(path_key);
        }
        Ok(created)
    }

    /// List all persisted function folder path keys.
    pub async fn list_function_folders(&self) -> DbResult<Vec<String>> {
        let records = self.system_store.load_function_folders().await?;
        let mut paths: Vec<String> = records
            .iter()
            .filter_map(|r| {
                r.get("path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .collect();
        paths.sort();
        Ok(paths)
    }

    /// Rename a function folder subtree by rekeying all records whose path is
    /// `from` or prefixed by `from + "/"`, preserving each record's
    /// `ResourceMeta` (owner / group / mode). Refused while stored functions
    /// are still named under `from` (they live in a flat namespace keyed by
    /// name, not by folder path).
    ///
    /// Guards: `from` must exist; `to` must be free (no record at `to` itself
    /// nor any descendant of `to`). The migration is collected before any
    /// mutation, then applied save-new / remove-old, so a crash mid-way
    /// leaves the new row resolvable and the old row inert (the destination
    /// guard already guarantees the target subtree is empty, so writes
    /// cannot collide with surviving old keys).
    pub async fn rename_function_folder_as(
        &self,
        from: &[String],
        to: &[String],
        actor: Actor,
    ) -> DbResult<()> {
        self.authorize_access(
            &actor,
            &ResourcePath::FunctionFolder {
                path: from.to_vec(),
            },
            Action::Write,
        )
        .await
        .map_err(|e| DbError::Function(e.to_string()))?;

        let from_key = from.join("/");
        let to_key = to.join("/");

        // Guard: source must exist.
        if self
            .system_store
            .load_function_folder(&from_key)
            .await?
            .is_none()
        {
            return Err(DbError::NotFound(format!(
                "function folder '{}' not found",
                from_key
            )));
        }
        // Guard: destination must be free — no record at `to` itself nor any
        // descendant (`to` subtree empty).
        if self
            .system_store
            .load_function_folder(&to_key)
            .await?
            .is_some()
        {
            return Err(DbError::KeyExists(format!(
                "function folder '{}' already exists",
                to_key
            )));
        }
        let all = self.system_store.load_function_folders().await?;
        for rec in &all {
            if let Some(p) = rec.get("path").and_then(|v| v.as_str()) {
                if p == to_key || p.starts_with(&format!("{}/", to_key)) {
                    return Err(DbError::KeyExists(format!(
                        "function folder '{}' already exists",
                        p
                    )));
                }
            }
        }

        // Refuse while stored functions are still named under `from`: renaming
        // only folder rows would strip them of the folder's rights.
        let prefix_with_slash = format!("{}/", from_key);
        let mut named_under: TFxSet<String> = TFxSet::default();
        for rec in self.system_store.load_function_services().await? {
            if let Some(name) = rec.get("name").and_then(|v| v.as_str()) {
                if name == from_key || name.starts_with(&prefix_with_slash) {
                    named_under.insert(name.to_string());
                }
            }
        }
        for name in self.functions.list() {
            if name == from_key || name.starts_with(&prefix_with_slash) {
                named_under.insert(name);
            }
        }
        if !named_under.is_empty() {
            return Err(DbError::Function(format!(
                "cannot rename function folder '{from_key}': {} function(s) are still named under it",
                named_under.len()
            )));
        }

        // Collect the migrations up-front: (old_key, new_key, new_record, meta).
        let mut migrations: Vec<(String, String, QueryValue, ResourceMeta)> = Vec::new();
        for rec in all {
            let path = match rec.get("path").and_then(|v| v.as_str()) {
                Some(p) => p.to_string(),
                None => continue,
            };
            let is_self = path == from_key;
            let is_descendant = path.starts_with(&prefix_with_slash);
            if !is_self && !is_descendant {
                continue;
            }
            // Compute the new key by replacing the `from_key` prefix.
            let new_key = if is_self {
                to_key.clone()
            } else {
                // descendant: strip `from_key + "/"`, prepend `to_key + "/"`.
                format!("{}/{}", to_key, &path[prefix_with_slash.len()..])
            };
            let mut new_rec = rec.clone();
            if let QueryValue::Map(ref mut m) = new_rec {
                m.insert("path".to_string(), QueryValue::Str(new_key.clone()));
                // Reconstruct the segments vector for the new key.
                let new_segments: Vec<QueryValue> = new_key
                    .split('/')
                    .map(|s| QueryValue::Str(s.to_string()))
                    .collect();
                m.insert("segments".to_string(), QueryValue::List(new_segments));
            }
            let meta = ResourceMeta::from_record(&new_rec);
            migrations.push((path, new_key, new_rec, meta));
        }

        // Apply: save new records with preserved meta first, then remove old
        // keys (a crash between the two leaves the new row resolvable and the
        // old row inert). The destination guard already guaranteed no
        // collisions.
        for (_, new_key, new_rec, meta) in &migrations {
            self.system_store
                .save_function_folder(new_key, new_rec, meta)
                .await?;
        }
        for (old_key, _, _, _) in &migrations {
            self.system_store.remove_function_folder(old_key).await?;
        }

        Ok(())
    }

    /// Thin wrapper around [`rename_function_folder_as`] with `Actor::System`.
    pub async fn rename_function_folder(&self, from: &[String], to: &[String]) -> DbResult<()> {
        self.rename_function_folder_as(from, to, Actor::System)
            .await
    }

    // ========================================================================
    // Function invocation
    // ========================================================================

    /// Access the database-global variables store.
    pub fn globals(&self) -> &Arc<GlobalVars> {
        &self.globals
    }

    /// Create a fresh batch context for use with [`invoke_function_with_batch`].
    pub fn new_batch_context(&self) -> Arc<BatchContext> {
        Arc::new(BatchContext::new())
    }

    /// Set the network egress allowlist (host patterns for HTTP fetch).
    ///
    /// Default is empty (deny all). Must be called before any function
    /// invocation that uses `ctx.http_fetch()`.
    pub fn set_net_allowlist(&mut self, allowlist: Vec<String>) {
        self.net_allowlist = Arc::new(
            super::super::super::super::gateway::net_grants::NetGrantsCache::new(allowlist),
        );
    }

    /// Invoke a function by name with the given parameters.
    ///
    /// Each call gets a fresh per-invocation batch context (no data sharing
    /// between calls). Use [`invoke_function_with_batch`] for multi-call
    /// batched invocation.
    pub async fn invoke_function(&self, name: &str, params: Params) -> DbResult<QueryValue> {
        self.invoke_function_as(name, params, Actor::System).await
    }

    /// Like [`invoke_function`] but with an explicit [`Actor`].
    pub async fn invoke_function_as(
        &self,
        name: &str,
        params: Params,
        caller: Actor,
    ) -> DbResult<QueryValue> {
        self.invoke_function_root(name, params, None, caller, None)
            .await
            .map_err(InvokeFailure::into_db_error)
    }

    /// Invoke a function sharing an existing batch context.
    ///
    /// Multiple invocations sharing the same `batch` can exchange data
    /// through it ("function A writes, function B reads").
    pub async fn invoke_function_with_batch(
        &self,
        name: &str,
        params: Params,
        batch: &Arc<BatchContext>,
    ) -> DbResult<QueryValue> {
        self.invoke_function_with_batch_as(name, params, batch, Actor::System)
            .await
    }

    /// Like [`invoke_function_with_batch`] but with an explicit [`Actor`].
    pub async fn invoke_function_with_batch_as(
        &self,
        name: &str,
        params: Params,
        batch: &Arc<BatchContext>,
        caller: Actor,
    ) -> DbResult<QueryValue> {
        self.invoke_function_root(name, params, Some(batch), caller, None)
            .await
            .map_err(InvokeFailure::into_db_error)
    }

    /// Invoke a function with database read/write access (slice 8b).
    ///
    /// Builds an [`FnCtx`] that carries a [`DbGateway`] routing through
    /// [`ShamirDb::execute`] so the function can call
    /// `ctx.db().table("t").insert(doc)` / `.query(filter)` / `.get(key)`.
    ///
    /// Each db host-import call is autocommitted independently (no enclosing
    /// transaction). Full transactional integration (RYOW/SSI) is deferred
    /// until functions execute as batch ops.
    ///
    /// `db_name` is the database to route through, `repo` is the default
    /// repository for table operations.
    pub async fn invoke_function_in_db(
        &self,
        db_name: &str,
        repo: &str,
        name: &str,
        params: Params,
    ) -> DbResult<QueryValue> {
        self.invoke_function_in_db_as(db_name, repo, name, params, Actor::System)
            .await
    }

    /// Like [`invoke_function_in_db`] but with an explicit [`Actor`].
    pub async fn invoke_function_in_db_as(
        &self,
        db_name: &str,
        repo: &str,
        name: &str,
        params: Params,
        caller: Actor,
    ) -> DbResult<QueryValue> {
        self.invoke_function_in_db_as_with_gateway_code(db_name, repo, name, params, caller)
            .await
            .map_err(InvokeFailure::into_db_error)
    }

    /// Like [`invoke_function_in_db_as`] but preserves the stable code of the
    /// failure that actually ESCAPED the invocation, for the outer batch
    /// `Call`.
    ///
    /// The code is read from the escaping `FunctionError` through its `code()`
    /// accessor - there is no shared slot, so an earlier refused gateway call
    /// cannot contribute a code to a later unrelated failure.
    pub(crate) async fn invoke_function_in_db_as_with_gateway_code(
        &self,
        db_name: &str,
        repo: &str,
        name: &str,
        params: Params,
        caller: Actor,
    ) -> Result<QueryValue, InvokeFailure> {
        self.invoke_function_root(name, params, None, caller, Some((db_name, repo)))
            .await
    }

    /// Like [`invoke_function_in_db`] but shares an existing batch context.
    pub async fn invoke_function_in_db_with_batch(
        &self,
        db_name: &str,
        repo: &str,
        name: &str,
        params: Params,
        batch: &Arc<BatchContext>,
    ) -> DbResult<QueryValue> {
        self.invoke_function_in_db_with_batch_as(db_name, repo, name, params, batch, Actor::System)
            .await
    }

    /// Like [`invoke_function_in_db_with_batch`] but with an explicit [`Actor`].
    pub async fn invoke_function_in_db_with_batch_as(
        &self,
        db_name: &str,
        repo: &str,
        name: &str,
        params: Params,
        batch: &Arc<BatchContext>,
        caller: Actor,
    ) -> DbResult<QueryValue> {
        self.invoke_function_root(name, params, Some(batch), caller, Some((db_name, repo)))
            .await
            .map_err(InvokeFailure::into_db_error)
    }
}
