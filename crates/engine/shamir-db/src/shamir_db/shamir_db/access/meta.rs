use std::borrow::Cow;
use std::sync::Arc;

#[cfg(test)]
use std::future::poll_fn;
#[cfg(test)]
use std::future::Future;
#[cfg(test)]
use std::task::Poll;

use shamir_engine::function::Security;
use shamir_types::types::value::QueryValue;

use crate::access::{
    escape_resource_diagnostic, Actor, Mode, ResourceMeta, ResourcePath, ResourcePathRef,
};
#[cfg(test)]
use crate::shamir_db::shamir_db::core::FunctionDdlHookPoint;
use crate::{DbError, DbResult};

use super::super::ShamirDb;

/// The metadata of a live name whose catalogue row is missing.
fn unpublished_meta() -> ResourceMeta {
    ResourceMeta::owned_enforced(Actor::System)
}

/// Second-layer guard: decode `ResourceMeta` only from a `Map` record; a
/// non-map row reaching this point (catalogue corruption that slipped past
/// the read-level guards) is an Internal error, never default-open meta.
pub(super) fn checked_meta(record: &QueryValue, kind: &str) -> DbResult<ResourceMeta> {
    match record {
        QueryValue::Map(_) => Ok(ResourceMeta::from_record(record)),
        _ => Err(DbError::Internal(format!(
            "corrupt {kind} catalogue record: not a map"
        ))),
    }
}

impl ShamirDb {
    /// The ownership gate (task #2630): creators `.read()` it around an
    /// owner-stamping save; `drop user` `.write()`s it across the
    /// owned-objects check and the port drop. Contention model: rare
    /// admin/DDL operations, never a per-record hot path.
    pub(in crate::shamir_db) fn ownership_gate(&self) -> &Arc<tokio::sync::RwLock<()>> {
        &self.ownership_gate
    }

    /// The per-instance ownership-gate test probe (cfg(test) only). A test
    /// arms it by installing its `Notify` before racing the gate; when
    /// armed, `add_table_as_locked` notifies it the moment the gate's SHARED
    /// acquisition actually suspends behind the EXCLUSIVE holder. Unused
    /// instances cost nothing.
    #[cfg(test)]
    pub(in crate::shamir_db) fn ownership_gate_probe(
        &self,
    ) -> &Arc<std::sync::OnceLock<Arc<tokio::sync::Notify>>> {
        &self.ownership_gate_probe
    }

    /// Acquire the ownership gate SHARED via the real acquisition future, and
    /// when the per-instance test probe is armed, notify it the FIRST time
    /// the acquisition suspends (`Poll::Pending` — i.e. the create is
    /// genuinely queued behind the gate's EXCLUSIVE holder). Deterministic
    /// test seam for task #2630: cfg(test) only, per-instance probe,
    /// identical poll result.
    #[cfg(test)]
    pub(in crate::shamir_db) async fn read_ownership_gate_notifying(
        &self,
    ) -> tokio::sync::RwLockReadGuard<'_, ()> {
        let read_fut = self.ownership_gate.read();
        tokio::pin!(read_fut);
        poll_fn(|cx| match read_fut.as_mut().poll(cx) {
            Poll::Pending => {
                if let Some(probe) = self.ownership_gate_probe.get() {
                    probe.notify_one();
                }
                Poll::Pending
            }
            ready @ Poll::Ready(_) => ready,
        })
        .await
    }

    /// Task #2630 — owner-liveness re-validation performed under the SHARED
    /// ownership gate just before an owner-stamping catalogue save: with a
    /// resolver installed, an `Actor::User` or `Actor::Admin` owner must
    /// still resolve, or the create is refused instead of committing a row
    /// owned by a principal a concurrent `drop user` is removing. Admin
    /// owners are validated like User owners because `Actor::to_owner_id`
    /// persists `Admin(id)` and `User(id)` identically
    /// (`shamir-types/src/entries/access/identity.rs`) — the drop's owner
    /// scan cannot tell them apart, so a stale Admin id would orphan exactly
    /// like a stale User id. `Actor::System` bypass; with NO resolver
    /// installed the check is a no-op — the documented permissive fallback
    /// for embedded/no-directory deployments (§1),
    /// where `drop user` itself is `not_supported`.
    pub(in crate::shamir_db) async fn ensure_owner_alive(&self, actor: &Actor) -> DbResult<()> {
        let (Actor::Admin(p64) | Actor::User(p64)) = actor else {
            return Ok(());
        };
        let Some(resolver) = self.principal_resolver() else {
            return Ok(());
        };
        if resolver.resolve(*p64).is_none() {
            return Err(DbError::Validation(format!(
                "owner '{p64}' no longer exists"
            )));
        }
        Ok(())
    }

    pub(crate) async fn set_table_resource_meta_locked(
        &self,
        db: &str,
        store: &str,
        table: &str,
        meta: &ResourceMeta,
        _control: &crate::shamir_db::shamir_db::ReplicationControlGuard<'_>,
    ) -> DbResult<()> {
        let mut record = self
            .system_store
            .load_table_record(db, store, table)
            .await?
            .ok_or_else(|| {
                DbError::NotFound(format!("table '{}/{}/{}' not found", db, store, table))
            })?;
        meta.inject_into(&mut record);
        self.system_store.save_table_meta(&record).await
    }

    /// Whether `table` is live without the catalogue row its creation writes:
    /// between the two, or after a rename moved the row. Such a name is closed,
    /// not open. Only the catalogue's creations mint a store id; a table
    /// without one is closed only while a rename holds it frozen.
    fn table_awaits_row(&self, db: &str, store: &str, table: &str) -> bool {
        let Some(repo) = self.get_db(db).and_then(|db| db.get_repo(store)) else {
            return false;
        };
        repo.table_config(table).is_some_and(|config| {
            config.store_id.is_some()
                || repo
                    .core()
                    .catalog()
                    .initialized_table(table)
                    .is_some_and(|open| open.needs_write_barrier())
        })
    }

    /// The same for a repository being renamed or a migration destination. One
    /// registered through the engine API (tables, none with a store id) never
    /// had a row and stays open.
    fn repo_awaits_row(&self, db: &str, store: &str) -> bool {
        let Some(repo) = self.get_db(db).and_then(|db| db.get_repo(store)) else {
            return false;
        };
        let tables = repo.list_table_names();
        tables.is_empty()
            || tables.iter().any(|table| {
                repo.table_config(table)
                    .is_some_and(|config| config.store_id.is_some())
            })
    }

    // ========================================================================
    // Resource metadata resolver + groups (P3 metadata plates)
    // ========================================================================

    /// Resolve the [`ResourceMeta`] for a given [`ResourcePath`].
    ///
    /// - **Record / Index** inherit their Table's meta.
    /// - **Root** and unknown / missing paths default to [`ResourceMeta::open`].
    /// - All other mode-bearing objects read from the persistent catalogue.
    /// - **FunctionNamespace** is stored as a settings entry keyed
    ///   `"fn_namespace_meta"`, defaulting to `open()`.
    ///
    /// # Fail-closed guarantee
    ///
    /// A real catalogue-read error (`Err`) is distinguished from a
    /// legitimate "record genuinely absent" (`Ok(None)`) and propagated as
    /// `Err` — it must NEVER collapse into [`ResourceMeta::default`] (which
    /// is [`ResourceMeta::open`], owner=System, mode `0o777`). Doing so
    /// would turn a transient/structural storage failure into a full auth
    /// bypass on the affected resource. The sole intentional `Ok(None)` →
    /// `open()` fallback is `FunctionFolder` (#118, implicit folders that
    /// were never explicitly `CREATE`d) — see that branch's comment.
    pub async fn resource_meta(&self, path: &ResourcePath) -> DbResult<ResourceMeta> {
        self.resource_meta_ref(path.as_ref()).await
    }

    pub(super) async fn resource_meta_ref(
        &self,
        path: ResourcePathRef<'_>,
    ) -> DbResult<ResourceMeta> {
        let table_path = match path {
            ResourcePathRef::Record {
                db, store, table, ..
            }
            | ResourcePathRef::Index {
                db, store, table, ..
            } => ResourcePathRef::Table { db, store, table },
            _ => path,
        };

        match table_path {
            ResourcePathRef::Database { db } => match self.system_store.load_database(db).await {
                Ok(Some(r)) => checked_meta(&r, "database"),
                Ok(None) => Ok(ResourceMeta::default()), // genuinely absent — still open by design
                Err(e) => {
                    log::warn!(
                        "resource_meta: failed to load database '{}' meta: {}",
                        escape_resource_diagnostic(db),
                        escape_resource_diagnostic(&e.to_string())
                    );
                    Err(e)
                }
            },
            ResourcePathRef::Store { db, store } => {
                match self.system_store.load_repository(db, store).await {
                    Ok(Some(r)) => checked_meta(&r, "repository"),
                    Ok(None) if self.repo_awaits_row(db, store) => Ok(unpublished_meta()),
                    Ok(None) => Ok(ResourceMeta::default()), // genuinely absent — still open by design
                    Err(e) => {
                        log::warn!(
                            "resource_meta: failed to load store '{}/{}' meta: {}",
                            escape_resource_diagnostic(db),
                            escape_resource_diagnostic(store),
                            escape_resource_diagnostic(&e.to_string())
                        );
                        Err(e)
                    }
                }
            }
            ResourcePathRef::Table { db, store, table } => {
                match self.system_store.load_table_record(db, store, table).await {
                    Ok(Some(r)) => checked_meta(&r, "table"),
                    Ok(None) if self.table_awaits_row(db, store, table) => Ok(unpublished_meta()),
                    Ok(None) => Ok(ResourceMeta::default()), // genuinely absent — still open by design
                    Err(e) => {
                        log::warn!(
                            "resource_meta: failed to load table '{}/{}/{}' meta: {}",
                            escape_resource_diagnostic(db),
                            escape_resource_diagnostic(store),
                            escape_resource_diagnostic(table),
                            escape_resource_diagnostic(&e.to_string())
                        );
                        Err(e)
                    }
                }
            }
            ResourcePathRef::Function { name } => {
                match self.system_store.load_function_service(name).await {
                    Ok(Some(r)) => checked_meta(&r, "function"),
                    Ok(None) => Ok(ResourceMeta::default()), // genuinely absent — still open by design
                    Err(e) => {
                        log::warn!(
                            "resource_meta: failed to load function '{}' meta: {}",
                            escape_resource_diagnostic(name),
                            escape_resource_diagnostic(&e.to_string())
                        );
                        Err(e)
                    }
                }
            }
            ResourcePathRef::FunctionFolder { .. }
            | ResourcePathRef::FunctionFolderPrefix { .. } => {
                let result = match table_path {
                    ResourcePathRef::FunctionFolder { path } => {
                        self.system_store.load_function_folder_path(path).await
                    }
                    ResourcePathRef::FunctionFolderPrefix { prefix } => {
                        self.system_store.load_function_folder(prefix).await
                    }
                    _ => unreachable!(),
                };
                match result {
                    Ok(Some(r)) => Ok(ResourceMeta::from_record(&r)),
                    // Read persisted meta if the folder was explicitly created;
                    // fall back to open so functions with slash-names under
                    // implicit (never-created) folders are not denied (#118).
                    // This is a genuine "never created" case, NOT an error —
                    // do not change this arm.
                    Ok(None) => Ok(ResourceMeta::default()),
                    Err(e) => {
                        // L3-RV-TYPES-A7B1FCEC (a): the failure diagnostic must
                        // carry the FULL folder path, not just the last
                        // segment. The join runs only here — on the cold
                        // (error) path — so the hot authorization traversal
                        // performs no diagnostic allocation on success.
                        let path_key: Cow<'_, str> = match table_path {
                            ResourcePathRef::FunctionFolderPrefix { prefix } => {
                                Cow::Borrowed(prefix)
                            }
                            ResourcePathRef::FunctionFolder { path } => Cow::Owned(path.join("/")),
                            _ => unreachable!(),
                        };
                        log::warn!(
                            "resource_meta: failed to load function folder '{}' meta: {}",
                            escape_resource_diagnostic(&path_key),
                            escape_resource_diagnostic(&e.to_string())
                        );
                        Err(e)
                    }
                }
            }
            ResourcePathRef::FunctionNamespace => {
                match self.system_store.load_setting("fn_namespace_meta").await {
                    Ok(Some(v)) => Ok(ResourceMeta::from_record(&v)),
                    Ok(None) => Ok(ResourceMeta::default()), // genuinely absent — still open by design
                    Err(e) => {
                        log::warn!(
                            "resource_meta: failed to load function namespace meta: {}",
                            escape_resource_diagnostic(&e.to_string())
                        );
                        Err(e)
                    }
                }
            }
            // Root — full persisted meta, settings key "root_meta". Mirrors
            // the FunctionNamespace arm above. Default (absent key) is
            // System-owned, `0o751` — Other keeps the EXECUTE (traverse) bit
            // but loses READ, so top-level database ENUMERATION (`List`,
            // Read-mapped) is closed to non-owner/non-System actors by
            // default (task #615/#620), while traversal into a nested
            // resource an actor separately holds rights on (Database/Table/
            // Function/User/Group) still works — `authorize_access`'s
            // ancestor-traversal check requires Execute on every ancestor
            // INCLUDING Root for any nested path, so dropping Root's
            // Execute bit too (0o750) would collaterally deny access to
            // every nested resource for every non-owner actor, not just
            // Root listing (discovered via full-suite regression while
            // implementing task #620 — do not repeat that mistake). "Write
            // to root" (creating a top-level database) was already
            // narrowed to owner-only (task #552). An operator who wants
            // open listing can explicitly `chmod` via `set_resource_meta`.
            ResourcePathRef::Root => match self.system_store.load_setting("root_meta").await {
                Ok(Some(v)) => Ok(ResourceMeta::from_record(&v)),
                Ok(None) => Ok(ResourceMeta {
                    owner: Actor::System,
                    group: None,
                    mode: 0o751,
                }),
                Err(e) => {
                    log::warn!(
                        "resource_meta: failed to load root meta: {}",
                        escape_resource_diagnostic(&e.to_string())
                    );
                    Err(e)
                }
            },
            // WasmCompiler — persisted meta, settings key "wasm_compiler_meta".
            // Absent key -> System-owned, 0o700: compiling source runs a host
            // process, so only a superuser until an administrator opens it.
            // A stored entry is honoured as written, whatever its mode.
            ResourcePathRef::WasmCompiler => {
                match self.system_store.load_setting("wasm_compiler_meta").await {
                    Ok(Some(v)) => Ok(ResourceMeta::from_record(&v)),
                    Ok(None) => Ok(ResourceMeta {
                        owner: Actor::System,
                        group: None,
                        mode: 0o700,
                    }),
                    Err(e) => {
                        log::warn!(
                            "resource_meta: failed to load wasm compiler meta: {}",
                            escape_resource_diagnostic(&e.to_string())
                        );
                        Err(e)
                    }
                }
            }
            // ActivityView — mirrors the WasmCompiler arm above, keyed
            // "activity_view_meta". Absent key -> System-owned, 0o755:
            // the activity view (`ListActivity { scope: All }`, release-1
            // R4b) follows the same global-singleton POSIX-mode gate as
            // WasmCompiler (`ResourcePath::ActivityView`). Cross-user
            // listing requires Manage on this singleton; Own-scope
            // listing never reaches this path. No self-lockout guardrail
            // (same reasoning as the WasmCompiler arm).
            ResourcePathRef::ActivityView => {
                match self.system_store.load_setting("activity_view_meta").await {
                    Ok(Some(v)) => Ok(ResourceMeta::from_record(&v)),
                    Ok(None) => Ok(ResourceMeta {
                        owner: Actor::System,
                        group: None,
                        mode: 0o755,
                    }),
                    Err(e) => {
                        log::warn!(
                            "resource_meta: failed to load activity view meta: {}",
                            escape_resource_diagnostic(&e.to_string())
                        );
                        Err(e)
                    }
                }
            }
            // User — a FIXED, computed 3-tier rule, never persisted.
            // Task #559: the owner is the REAL principal64 resolved from
            // the directory via the injected PrincipalResolver. With a
            // resolver installed, `resolve_by_name` yields the user's true
            // minted id, so the user owns their own path (System bypasses;
            // the user themselves gets Read+Manage; everyone else denied
            // via the `0o750` mode). With NO resolver installed, name→id
            // resolution is unavailable — the design doc's "absent resolver
            // → names resolve to null" framing means we DEGRADE to a
            // System-owned open-ish meta (no synthetic hash-based owner is
            // synthesised — that interim bridge is retired here, NOT kept
            // alive). Only System can then manage a User resource in the
            // no-directory case; regular access-control on opaque ids is
            // otherwise unchanged.
            ResourcePathRef::User { name } => {
                let owner = self
                    .principal_resolver()
                    .and_then(|r| r.resolve_by_name(name))
                    .map(|info| Actor::User(info.principal64))
                    .unwrap_or(Actor::System);
                Ok(ResourceMeta {
                    owner,
                    group: None,
                    mode: 0o750,
                })
            }
            // Group — persisted `owner` on the existing group record,
            // computed mode. `group: Some(group_id)` makes a group's own
            // members a real permission class (roster-read for members).
            // Confirmed not-found falls back to `ResourceMeta::open()`
            // (mirrors the FunctionFolder "never created" convention above —
            // a nonexistent group is not an error case for meta resolution).
            // Any OTHER error from `resolve_group_id` (e.g. a real storage/
            // catalogue-read failure) must propagate as `Err`, not collapse
            // into a fail-open default-open ResourceMeta.
            ResourcePathRef::Group { name } => {
                let group_id = match self.resolve_group_name(name).await {
                    Ok(id) => id,
                    Err(DbError::NotFound(_)) => return Ok(ResourceMeta::open()),
                    Err(e) => return Err(e),
                };
                match self.system_store.load_group(group_id).await {
                    Ok(Some(rec)) => Ok(ResourceMeta {
                        owner: ResourceMeta::owner_field(&rec).unwrap_or(Actor::System),
                        group: Some(group_id),
                        mode: 0o750,
                    }),
                    Ok(None) => Ok(ResourceMeta::open()),
                    Err(e) => {
                        log::warn!(
                            "resource_meta: failed to load group '{}' meta: {}",
                            escape_resource_diagnostic(name),
                            escape_resource_diagnostic(&e.to_string())
                        );
                        Err(e)
                    }
                }
            }
            // Record/Index already resolved to Table above; if something
            // slips through, return open.
            ResourcePathRef::Record { .. } | ResourcePathRef::Index { .. } => {
                Ok(ResourceMeta::open())
            }
        }
    }

    /// Update function metadata from a fresh catalogue row while holding the
    /// per-function DDL lock. The closure must derive its result only from the
    /// supplied current metadata and the requested operation.
    pub(crate) async fn update_function_resource_meta<F, E, M>(
        &self,
        name: &str,
        update: F,
        map_storage_error: M,
    ) -> Result<(), E>
    where
        F: FnOnce(ResourceMeta) -> Result<ResourceMeta, E> + Send,
        E: Send,
        M: Fn(DbError) -> E + Send,
    {
        self.update_function_row(name, update, map_storage_error, false)
            .await
    }

    /// CHOWN of a function: a change of owner drops `setuid` and `definer`,
    /// so what ran as the old owner does not start to run as the new one.
    pub(crate) async fn hand_over_function<F, E, M>(
        &self,
        name: &str,
        update: F,
        map_storage_error: M,
    ) -> Result<(), E>
    where
        F: FnOnce(ResourceMeta) -> Result<ResourceMeta, E> + Send,
        E: Send,
        M: Fn(DbError) -> E + Send,
    {
        self.update_function_row(name, update, map_storage_error, true)
            .await
    }

    async fn update_function_row<F, E, M>(
        &self,
        name: &str,
        update: F,
        map_storage_error: M,
        drop_escalation_on_new_owner: bool,
    ) -> Result<(), E>
    where
        F: FnOnce(ResourceMeta) -> Result<ResourceMeta, E> + Send,
        E: Send,
        M: Fn(DbError) -> E + Send,
    {
        let _function_guard = self.function_ddl_locks.lock(name).await;
        let mut record = self
            .system_store
            .load_function(name)
            .await
            .map_err(&map_storage_error)?
            .ok_or_else(|| {
                map_storage_error(DbError::NotFound(format!("function '{}' not found", name)))
            })?;
        let current_meta = ResourceMeta::from_record(&record);
        #[cfg(test)]
        self.function_ddl_test_hook(FunctionDdlHookPoint::MetaAfterRowReadBeforeWrite)
            .await;
        let previous_owner = current_meta.owner.clone();
        let mut updated = update(current_meta)?;
        // What ran as the old owner must not start to run as the new one.
        let handed_over = drop_escalation_on_new_owner && updated.owner != previous_owner;
        if handed_over {
            updated.mode = Mode::with_setuid(updated.mode, false);
            if let QueryValue::Map(fields) = &mut record {
                if fields.contains_key("security") {
                    fields.insert(
                        "security".to_string(),
                        QueryValue::Str(Security::Invoker.to_string()),
                    );
                }
            }
        }
        updated.inject_into(&mut record);
        self.system_store
            .save_function_meta_record(name, &record)
            .await
            .map_err(map_storage_error)?;
        if handed_over {
            if let Some(mut meta) = self.function_meta.get_mut(name) {
                meta.security = Security::Invoker;
            }
        }
        Ok(())
    }

    /// Durable write of [`ResourceMeta`] for a mode-bearing resource.
    ///
    /// Loads the existing catalogue record, injects the new meta fields,
    /// and writes it back. This is the storage API; DDL wiring (chmod/chown)
    /// is deferred to a later slice.
    pub async fn set_resource_meta(
        &self,
        path: &ResourcePath,
        meta: &ResourceMeta,
    ) -> DbResult<()> {
        match path {
            ResourcePath::Database { db } => {
                let rec = self
                    .system_store
                    .load_database(db)
                    .await?
                    .ok_or_else(|| DbError::NotFound(format!("database '{}' not found", db)))?;
                let mut rec = rec;
                meta.inject_into(&mut rec);
                self.system_store.save_database_meta(db, &rec).await
            }
            ResourcePath::Store { db, store } => {
                let rec = self
                    .system_store
                    .load_repository(db, store)
                    .await?
                    .ok_or_else(|| {
                        DbError::NotFound(format!("store '{}/{}' not found", db, store))
                    })?;
                let mut rec = rec;
                meta.inject_into(&mut rec);
                self.system_store.save_repository_meta(&rec).await
            }
            ResourcePath::Table { db, store, table } => {
                let _control = self.lock_replication_control().await;
                self.set_table_resource_meta_locked(db, store, table, meta, &_control)
                    .await
            }
            ResourcePath::Function { name } => {
                self.update_function_resource_meta(name, |_| Ok(meta.clone()), |error| error)
                    .await
            }
            ResourcePath::FunctionFolder { path: segments } => {
                let path_key = segments.join("/");
                let rec = self
                    .system_store
                    .load_function_folder(&path_key)
                    .await?
                    .ok_or_else(|| {
                        DbError::NotFound(format!("function folder '{}' not found", path_key))
                    })?;
                let mut rec = rec;
                meta.inject_into(&mut rec);
                self.system_store
                    .save_function_folder_meta(&path_key, &rec)
                    .await
            }
            ResourcePath::FunctionNamespace => {
                let mut m = shamir_types::types::common::new_map();
                m.insert(
                    "key".to_string(),
                    QueryValue::Str("fn_namespace_meta".to_string()),
                );
                let mut rec = QueryValue::Map(m);
                meta.inject_into(&mut rec);
                self.system_store
                    .save_setting("fn_namespace_meta", &rec)
                    .await
            }
            // Root — mirrors the FunctionNamespace write arm above, keyed
            // "root_meta" (task #552).
            //
            // Guardrail: reject a chmod/chown that would leave Root with a
            // non-System owner AND no owner-Execute bit. `Actor::System`
            // bypasses `permits()` unconditionally and can always recover;
            // a non-System owner without owner-Execute would have no way
            // back in. This checks the NEW meta being written (`meta.owner`
            // / `meta.mode`), not the meta being replaced — a review of an
            // earlier revision of this guard found that checking the OLD
            // (`current`) owner instead let the lockout through via two
            // ordinary, separately-authorized calls: (1) while Root is
            // still System-owned, chmod clears owner-Execute (allowed —
            // System doesn't need the bit); (2) a SEPARATE chown then hands
            // Root to a non-System actor without touching mode, inheriting
            // the already-cleared bit — the old check only looked at
            // `current.owner` (still System at the time of call 2) and
            // never fired. Checking the actor/bits actually being persisted
            // closes both the single-call and the two-call sequence.
            ResourcePath::Root => {
                if meta.owner != Actor::System
                    && !Mode::is_set(
                        meta.mode,
                        shamir_types::access::PermClass::Owner,
                        shamir_types::access::Perm::Execute,
                    )
                {
                    return Err(DbError::Validation(format!(
                        "chmod/chown would leave Root owned by non-System owner {} without \
                         owner-Execute (unrecoverable self-lockout — System always bypasses \
                         permits() and can always recover, but a non-System owner cannot)",
                        meta.owner
                    )));
                }
                let mut m = shamir_types::types::common::new_map();
                m.insert("key".to_string(), QueryValue::Str("root_meta".to_string()));
                let mut rec = QueryValue::Map(m);
                meta.inject_into(&mut rec);
                self.system_store.save_setting("root_meta", &rec).await
            }
            // WasmCompiler — mirrors the FunctionNamespace write arm above,
            // keyed "wasm_compiler_meta" (task #607). No Root-style
            // self-lockout guardrail: that guard is specific to Root's
            // "always need a way back in via System bypass" concern, not
            // applicable here — a locked-down WasmCompiler simply means
            // Rust-source compilation is denied, recoverable via System.
            ResourcePath::WasmCompiler => {
                let mut m = shamir_types::types::common::new_map();
                m.insert(
                    "key".to_string(),
                    QueryValue::Str("wasm_compiler_meta".to_string()),
                );
                let mut rec = QueryValue::Map(m);
                meta.inject_into(&mut rec);
                self.system_store
                    .save_setting("wasm_compiler_meta", &rec)
                    .await
            }
            // Group — mirrors the FunctionNamespace write arm's shape, but
            // only `owner` is settable (per the design doc, group `mode`
            // stays fixed/computed at 0o750 — no demonstrated need for
            // per-group chmod yet).
            ResourcePath::Group { name } => {
                let group_ref = crate::query::admin::GroupRef::Name { name: name.clone() };
                let group_id = self.resolve_group_id(&group_ref).await?;
                // §81 / #563: hold the per-group_id lock across the whole
                // load→set-owner→save_group RMW so a concurrent
                // add/remove-member/rename/drop on the SAME group_id can't
                // lose this chown (or get its own change lost by this chown's
                // stale-read overwrite).
                let group_lock = self
                    .group_member_locks()
                    .entry(group_id)
                    .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
                    .clone();
                let _group_guard = group_lock.lock().await;
                self.system_store
                    .set_group_owner(group_id, meta.owner.to_owner_id())
                    .await
            }
            // User, Record, Index — not directly settable via catalogue in
            // this slice. User meta is a fixed, computed rule (never
            // persisted — see the `resource_meta` arm above); Record/Index
            // inherit from their Table.
            _ => Err(DbError::NotFound(format!(
                "resource path '{}' does not support set_resource_meta in this slice",
                path
            ))),
        }
    }
}
