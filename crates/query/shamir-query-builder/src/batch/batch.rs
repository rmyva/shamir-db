use shamir_collections::{new_map, TMap};
use shamir_query_types::batch::{
    BatchLimits, BatchOp, BatchRequest, ForEachOp, IndexVisibility as WireIndexVisibility,
    IsolationLevel as WireIsolationLevel, QueryEntry, RequestDurability as WireRequestDurability,
    SubBatchOp,
};
use shamir_query_types::call::CallOp;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, ReadQuery, ScopeTable};
use shamir_query_types::subscribe::{SubscribeOp, UnsubscribeOp};

#[path = "op/into_batch_op/repo_admin.rs"]
mod repo_admin;

use super::durability::Durability;
use super::handle::Handle;
use super::index_visibility::IndexVisibility;
use super::into_batch_op::IntoBatchOp;
use super::isolation::Isolation;
use super::offline::{is_offline, BatchKind, Numeric};
use super::try_into_batch_op::TryIntoBatchOp;
use super::BuildError;
use crate::dict::{Detached, FieldResolver};
use crate::query::{Query, QueryBuildError};
use crate::write::BuilderError;

#[path = "op/ddl_entries.rs"]
mod ddl_entries;

#[path = "batch_refs.rs"]
mod batch_refs;

#[path = "runtime/offline/parts.rs"]
mod offline_parts;

/// Fluent batch assembler.
///
/// Accumulates query/write entries under string aliases and produces a
/// [`BatchRequest`].
///
/// `K` says what it may become. This is the numeric kind unless a program
/// without a server asks for the other one
/// ([`OfflineNames::batch`](super::offline::OfflineNames::batch)), which has no
/// way to a [`BatchRequest`].
#[derive(Debug, Clone)]
pub struct Batch<K: BatchKind = Numeric> {
    id: u64,
    name: Option<String>,
    transactional: bool,
    isolation: Option<WireIsolationLevel>,
    visibility_wait: Option<shamir_query_types::batch::VisibilityWait>,
    durability: Option<WireRequestDurability>,
    index_visibility: Option<WireIndexVisibility>,
    pub(crate) queries: TMap<String, QueryEntry>,
    return_all: bool,
    return_only: Option<Vec<String>>,
    limits: BatchLimits,
    scopes: Vec<ScopeTable>,
    /// Repos whose scope-table entry was set explicitly (`scopes` or
    /// `scope_auto`); automatic attachment never overrides them.
    explicit_scope_repos: Vec<String>,
    /// Deferred registration errors (duplicate aliases, unknown handles passed
    /// to `after`/`when`) — recorded at the call site and surfaced by
    /// [`Batch::try_build`] so a bad registration can never be silently lost.
    pub(crate) deferred_errors: Vec<BuildError>,
    /// What this kind keeps beside the numeric entries.
    kind: K,
}

impl Default for Batch {
    fn default() -> Self {
        Self::new()
    }
}

impl Batch {
    /// Create an empty batch with default settings.
    pub fn new() -> Self {
        Self::of(Numeric)
    }

    /// Create a named batch.
    pub fn named(name: impl Into<String>) -> Self {
        let mut b = Self::new();
        b.name = Some(name.into());
        b
    }
}

impl<K: BatchKind> Batch<K> {
    pub(in crate::batch) fn of(kind: K) -> Self {
        Self {
            id: 0,
            name: None,
            transactional: false,
            isolation: None,
            visibility_wait: None,
            durability: None,
            index_visibility: None,
            queries: new_map(),
            return_all: true,
            return_only: None,
            limits: BatchLimits::default(),
            scopes: Vec::new(),
            explicit_scope_repos: Vec::new(),
            deferred_errors: Vec::new(),
            kind,
        }
    }

    // ── config (chainable) ─────────────────────────────────────────

    /// Set the batch name.
    pub fn name(&mut self, name: impl Into<String>) -> &mut Self {
        self.name = Some(name.into());
        self
    }

    /// Set the client-provided request id (`u64`, echoed by the response;
    /// FK1 row 7 — presentation correlation values are mapped locally).
    pub fn id(&mut self, id: u64) -> &mut Self {
        self.id = id;
        self
    }

    /// Enable transactional semantics (MVCC).
    pub fn transactional(&mut self) -> &mut Self {
        self.transactional = true;
        self
    }

    /// Set the isolation level.
    pub fn isolation(&mut self, iso: Isolation) -> &mut Self {
        self.isolation = Some(iso.into());
        self
    }

    /// Carry a commit-only visibility policy (strict behaviour in VIS-1).
    pub fn visibility_wait(
        &mut self,
        wait: shamir_query_types::batch::VisibilityWait,
    ) -> &mut Self {
        self.visibility_wait = Some(wait);
        self
    }

    /// Set the durability level.
    pub fn durability(&mut self, d: Durability) -> &mut Self {
        self.durability = Some(match d {
            Durability::Buffered => WireRequestDurability::Buffered,
            Durability::Synced => WireRequestDurability::Synced,
        });
        self
    }

    /// Set the index-apply visibility for transactional commits (v4).
    pub fn index_visibility(&mut self, v: IndexVisibility) -> &mut Self {
        self.index_visibility = Some(match v {
            IndexVisibility::Sync => WireIndexVisibility::Sync,
            IndexVisibility::Async => WireIndexVisibility::Async,
        });
        self
    }

    /// Return all results (resets `return_only`).
    pub fn return_all(&mut self) -> &mut Self {
        self.return_all = true;
        self.return_only = None;
        self
    }

    /// Return only entries whose `return_result` flag is `true`.
    ///
    /// Sets `return_all = false` without specifying a `return_only` list.
    /// The executor will filter results to include only those aliases added
    /// via non-silent methods (or whose `return_result` was explicitly set
    /// to `true`), skipping entries added via `query_silent` / `op_silent`.
    pub fn return_flagged(&mut self) -> &mut Self {
        self.return_all = false;
        self.return_only = None;
        self
    }

    /// Return only the listed aliases.
    pub fn return_only(
        &mut self,
        aliases: impl IntoIterator<Item = impl Into<String>>,
    ) -> &mut Self {
        self.return_only = Some(aliases.into_iter().map(Into::into).collect());
        self.return_all = false;
        self
    }

    /// Override default execution limits.
    pub fn limits(&mut self, limits: BatchLimits) -> &mut Self {
        self.limits = limits;
        self
    }
}

impl Batch {
    /// Set the repo scope table (field-ID wire §B.6, BatchRequest member 13):
    /// one `[repo, Inc]` entry per field/row-bearing repo, at the outermost
    /// batch only; nested batches inherit. Inc is the server-issued 16-byte
    /// dictionary-incarnation token.
    pub fn scopes(&mut self, scopes: impl IntoIterator<Item = ScopeTable>) -> &mut Self {
        self.scopes = scopes.into_iter().collect();
        self.explicit_scope_repos = self.scopes.iter().map(|table| table.repo.clone()).collect();
        self
    }

    /// FK1-D §B.6: attach the dictionary scope table for a builder-side
    /// [`FieldResolver`] automatically — the caller no longer assembles
    /// `scopes` by hand. Replaces (never duplicates) any prior entry for the
    /// same repo; the Inc comes from the cached snapshot, never a placeholder.
    pub fn scope_auto(&mut self, scope: &dyn FieldResolver) -> &mut Self {
        for table in scope.scope_tables() {
            let repo = table.repo.clone();
            if is_offline(&table) {
                self.deferred_errors.push(BuildError::ForeignNames { repo });
                continue;
            }
            self.scopes.retain(|existing| existing.repo != repo);
            if !self.explicit_scope_repos.contains(&repo) {
                self.explicit_scope_repos.push(repo);
            }
            self.scopes.push(table);
        }
        self
    }
}

impl<K: BatchKind> Batch<K> {
    /// Attach a dictionary scope's repo table entries (FK1 §B.6): one
    /// `[repo, Inc]` entry per repo, replacing any previous *automatic*
    /// entry for that repo. An explicit [`Batch::scopes`] / [`Batch::scope_auto`]
    /// entry always wins and is never replaced here.
    ///
    /// A scope of the other kind of batch is a deferred error.
    pub(crate) fn attach_scope_tables(&mut self, tables: impl IntoIterator<Item = ScopeTable>) {
        for table in tables {
            if is_offline(&table) != K::OFFLINE {
                self.deferred_errors
                    .push(BuildError::ForeignNames { repo: table.repo });
                continue;
            }
            if K::OFFLINE || self.explicit_scope_repos.contains(&table.repo) {
                continue;
            }
            self.scopes.retain(|existing| existing.repo != table.repo);
            self.scopes.push(table);
        }
    }

    // FK1 §B tombstones: `result_encoding` (Name/Id selector) and
    // `interner_epochs` (ambient delta channel) are retired; the builder
    // always emits the numeric grammar with ID-keyed rows and no ambient
    // delta request.
}

impl Batch {
    // ── entry insertion ────────────────────────────────────────────

    /// Add a read query (returned in the response).
    ///
    /// Takes an already-built [`ReadQuery`]; to register a fluent
    /// [`crate::query::Query`] — whose textual fields lower through a
    /// dictionary scope at build time — use [`Batch::try_query`], which
    /// surfaces a dictionary refusal as a typed error instead of panicking and
    /// declares the scope. A [`ReadQuery`] carries none, so
    /// [`crate::query::Query::build`] refuses a scope that declares a repo.
    pub fn query(&mut self, alias: impl Into<String>, q: impl Into<ReadQuery>) -> Handle {
        self.add_entry(alias, BatchOp::Read(q.into()), true)
    }

    /// Add a read query (silent — not returned in the response).
    pub fn query_silent(&mut self, alias: impl Into<String>, q: impl Into<ReadQuery>) -> Handle {
        self.add_entry(alias, BatchOp::Read(q.into()), false)
    }

    /// Add a read query with explicit ordering dependencies, in one call.
    ///
    /// Equivalent to `query(...)` followed by `after(&handle, on)` for each
    /// entry in `after`, but registers the dependency at the same call site
    /// as the entry itself — no separate post-hoc statement, and no chance
    /// of transposing `dependent`/`on` (a real risk with the two-`&Handle`
    /// [`Batch::after`]).
    pub fn query_after(
        &mut self,
        alias: impl Into<String>,
        q: impl Into<ReadQuery>,
        after: &[&Handle],
    ) -> Handle {
        self.add_entry_after(alias, BatchOp::Read(q.into()), true, after)
    }
}

impl<K: BatchKind> Batch<K> {
    /// Fallible mirror of [`Batch::query`] for the fluent
    /// [`crate::query::Query`] builder.
    ///
    /// Consumes the query's own stored dictionary scope (bound via
    /// [`crate::query::Query::with_scope`]); an unknown field spelling is a
    /// typed [`QueryBuildError`] refusal — the builder never allocates an ID
    /// or touches the network.
    pub fn try_query(
        &mut self,
        alias: impl Into<String>,
        q: Query,
    ) -> Result<Handle, QueryBuildError> {
        self.add_query(alias, q, true, &[])
    }

    /// Fallible silent mirror of [`Batch::try_query`].
    pub fn try_query_silent(
        &mut self,
        alias: impl Into<String>,
        q: Query,
    ) -> Result<Handle, QueryBuildError> {
        self.add_query(alias, q, false, &[])
    }

    /// Fallible mirror of [`Batch::query_after`] for the fluent
    /// [`crate::query::Query`] builder (query's own stored scope).
    pub fn try_query_after(
        &mut self,
        alias: impl Into<String>,
        q: Query,
        after: &[&Handle],
    ) -> Result<Handle, QueryBuildError> {
        self.add_query(alias, q, true, after)
    }

    /// Lower a query through its own scope, register it and declare the scope.
    fn add_query(
        &mut self,
        alias: impl Into<String>,
        q: Query,
        return_result: bool,
        after: &[&Handle],
    ) -> Result<Handle, QueryBuildError> {
        let scopes = q.scope().scope_tables();
        let (query, labels) = q.detached().build_labelled()?;
        let handle = self.add_entry_after(alias, BatchOp::Read(query), return_result, after);
        self.kind.keep_labels(handle.slot(), labels);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Add an insert operation.
    ///
    /// Takes a pre-built wire op ([`InsertOp`] or any other
    /// [`IntoBatchOp`]). The scope-bearing fluent [`crate::write::Insert`]
    /// builder has NO implicit conversion — lower its textual keys through
    /// an explicit dictionary scope with [`Batch::try_insert`], or build it
    /// yourself via [`crate::write::Insert::build`] and register the
    /// resulting [`InsertOp`].
    pub fn insert(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Fallible, explicitly scoped insert: lowers the fluent
    /// [`crate::write::Insert`] builder's textual keys through `scope` and
    /// registers the resulting op, returning a typed [`BuilderError`] for an
    /// unknown spelling or a missing row. There is no scope-free shortcut:
    /// refusals cannot be bypassed.
    pub fn try_insert(
        &mut self,
        alias: impl Into<String>,
        op: crate::write::Insert,
        scope: &dyn crate::dict::FieldResolver,
    ) -> Result<Handle, BuilderError> {
        let scopes = scope.scope_tables();
        let built = BatchOp::Insert(K::codec(|| op.build(&Detached(scope)))?);
        let handle = self.add_entry(alias, built, true);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Fallible, explicitly scoped mirror of [`Batch::insert_after`].
    pub fn try_insert_after(
        &mut self,
        alias: impl Into<String>,
        op: crate::write::Insert,
        scope: &dyn crate::dict::FieldResolver,
        after: &[&Handle],
    ) -> Result<Handle, BuilderError> {
        let scopes = scope.scope_tables();
        let built = BatchOp::Insert(K::codec(|| op.build(&Detached(scope)))?);
        let handle = self.add_entry_after(alias, built, true, after);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Add an insert operation with explicit ordering dependencies.
    ///
    /// See [`Batch::query_after`] for the rationale (fluent, transposition-safe
    /// `after` at the registration call site).
    pub fn insert_after(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
        after: &[&Handle],
    ) -> Handle {
        self.add_entry_after(alias, op.into_batch_op(), true, after)
    }

    /// Add an update operation.
    pub fn update(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Add an update operation with explicit ordering dependencies.
    ///
    /// See [`Batch::query_after`] for the rationale.
    pub fn update_after(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
        after: &[&Handle],
    ) -> Handle {
        self.add_entry_after(alias, op.into_batch_op(), true, after)
    }

    /// Add an upsert (set) operation.
    pub fn upsert(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Add an upsert (set) operation with explicit ordering dependencies.
    ///
    /// See [`Batch::query_after`] for the rationale.
    pub fn upsert_after(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
        after: &[&Handle],
    ) -> Handle {
        self.add_entry_after(alias, op.into_batch_op(), true, after)
    }

    /// Add a delete operation.
    pub fn delete(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Add a delete operation with explicit ordering dependencies.
    ///
    /// See [`Batch::query_after`] for the rationale.
    pub fn delete_after(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
        after: &[&Handle],
    ) -> Handle {
        self.add_entry_after(alias, op.into_batch_op(), true, after)
    }

    // ── fallible write-op insertion ───────────────────────────────
    //
    // Mirrors of the update/upsert/delete entry methods, using each builder's
    // fallible build path and returning typed BuilderError values for missing
    // required fields. Successful operations retain the same wire shape.

    /// Fallible mirror of [`Batch::update`]: build `op` and add it, returning a
    /// typed error if [`crate::write::Update`] is missing its `.set()` payload.
    pub fn try_update(
        &mut self,
        alias: impl Into<String>,
        op: crate::write::Update,
    ) -> Result<Handle, BuilderError> {
        let scopes = op.scope_tables();
        let built = BatchOp::Update(op.detached().build()?);
        let handle = self.add_entry(alias, built, true);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Fallible mirror of [`Batch::update_after`].
    pub fn try_update_after(
        &mut self,
        alias: impl Into<String>,
        op: crate::write::Update,
        after: &[&Handle],
    ) -> Result<Handle, BuilderError> {
        let scopes = op.scope_tables();
        let built = BatchOp::Update(op.detached().build()?);
        let handle = self.add_entry_after(alias, built, true, after);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Fallible mirror of [`Batch::upsert`]: build `op` and add it, returning a
    /// typed error if [`crate::write::Upsert`] is missing its `.key()` /
    /// `.value()`.
    pub fn try_upsert(
        &mut self,
        alias: impl Into<String>,
        op: crate::write::Upsert,
    ) -> Result<Handle, BuilderError> {
        let scopes = op.scope_tables();
        let built = BatchOp::Set(op.detached().build()?);
        let handle = self.add_entry(alias, built, true);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Fallible mirror of [`Batch::upsert_after`].
    pub fn try_upsert_after(
        &mut self,
        alias: impl Into<String>,
        op: crate::write::Upsert,
        after: &[&Handle],
    ) -> Result<Handle, BuilderError> {
        let scopes = op.scope_tables();
        let built = BatchOp::Set(op.detached().build()?);
        let handle = self.add_entry_after(alias, built, true, after);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Fallible mirror of [`Batch::delete`]: build `op` and add it, returning a
    /// typed error if [`crate::write::Delete`] is missing its `.where_()` clause.
    pub fn try_delete(
        &mut self,
        alias: impl Into<String>,
        op: crate::write::Delete,
    ) -> Result<Handle, BuilderError> {
        let scopes = op.scope_tables();
        let built = BatchOp::Delete(op.detached().build()?);
        let handle = self.add_entry(alias, built, true);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Fallible mirror of [`Batch::delete_after`].
    pub fn try_delete_after(
        &mut self,
        alias: impl Into<String>,
        op: crate::write::Delete,
        after: &[&Handle],
    ) -> Result<Handle, BuilderError> {
        let scopes = op.scope_tables();
        let built = BatchOp::Delete(op.detached().build()?);
        let handle = self.add_entry_after(alias, built, true, after);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    // ── stored procedure call ────────────────────────────────────

    /// Call a stored function with positional parameters.
    ///
    /// The function runs in the default repository (`"main"`).
    /// Each parameter is converted to a [`FilterValue`], so you can pass
    /// literals (`lit(1)`, `"hello"`) as well as `$query` references
    /// from other batch handles.
    pub fn call(
        &mut self,
        alias: impl Into<String>,
        name: impl Into<String>,
        params: impl IntoIterator<Item = impl Into<FilterValue>>,
    ) -> Handle {
        let op = CallOp::new(name, params);
        self.add_entry(alias, BatchOp::Call(op), true)
    }

    /// Call a stored function in a specific repository.
    pub fn call_in_repo(
        &mut self,
        alias: impl Into<String>,
        name: impl Into<String>,
        repo: impl Into<String>,
        params: impl IntoIterator<Item = impl Into<FilterValue>>,
    ) -> Handle {
        let op = CallOp::in_repo(name, repo, params);
        self.add_entry(alias, BatchOp::Call(op), true)
    }
}

impl<K: BatchKind> Batch<K> {
    // ── nested sub-batch ──────────────────────────────────────────────

    /// Embed a nested body with explicit parameter bindings: a
    /// [`BatchRequest`] or a batch of the same kind.
    ///
    /// Registers a `BatchOp::Batch(SubBatchOp { batch, bind })` entry under
    /// `alias` and returns a [`Handle`] so outer queries can reference the
    /// sub-batch result via `$query` paths (e.g. `handle.first().field("id")`).
    ///
    /// `bind` maps parameter names to [`FilterValue`]s (typically `$query`
    /// references into the outer batch, or plain literals).  Inner queries
    /// reference these values via [`crate::val::param`].
    ///
    /// Use [`sub_batch_no_bind`][Self::sub_batch_no_bind] when no bindings
    /// are needed.
    pub fn sub_batch(
        &mut self,
        alias: impl Into<String>,
        inner: impl Into<K::Body>,
        bind: TMap<BindingSlot, FilterValue>,
    ) -> Handle {
        self.add_body(alias, inner.into(), |batch| {
            BatchOp::Batch(SubBatchOp { batch, bind })
        })
    }

    /// Embed a nested body with no parameter bindings.
    ///
    /// Convenience wrapper over [`sub_batch`][Self::sub_batch] for the common
    /// case where the inner batch is self-contained and requires no
    /// outer-scope values.
    pub fn sub_batch_no_bind(
        &mut self,
        alias: impl Into<String>,
        inner: impl Into<K::Body>,
    ) -> Handle {
        self.sub_batch(alias, inner, new_map())
    }

    // ── for-each loop ─────────────────────────────────────────────────

    /// Register a data-dependent for-each loop (`BatchOp::ForEach`, Epic04).
    ///
    /// `over` resolves to a list EXACTLY ONCE before the loop starts (it may be
    /// a `$query` reference, an `$fn` call, or a literal array — anything
    /// convertible to `FilterValue`). The loop body (`inner`) is planned once
    /// and executed once per element, with the current element bound to the
    /// parameter named `bind_row` — reference it inside `inner` via
    /// [`crate::val::param`].
    ///
    /// See `docs/dev-artifacts/design/oql-04-loops-foreach-adr.md` for the
    /// primitive's full semantics (result shape, `max_iterations` limit, error
    /// abort behavior).
    pub fn for_each(
        &mut self,
        alias: impl Into<String>,
        over: impl Into<FilterValue>,
        bind_row: u64,
        inner: impl Into<K::Body>,
    ) -> Handle {
        let (over, bind_row) = (over.into(), BindingSlot(bind_row));
        self.add_body(alias, inner.into(), |batch| {
            BatchOp::ForEach(ForEachOp {
                over,
                bind_row,
                batch,
            })
        })
    }

    fn add_body(
        &mut self,
        alias: impl Into<String>,
        inner: K::Body,
        op: impl FnOnce(BatchRequest) -> BatchOp,
    ) -> Handle {
        let (mut batch, names) = K::open(inner).unwrap_or_else(|error| {
            self.deferred_errors.push(error);
            Default::default()
        });
        // Nested bodies must not re-declare scopes (§B.6): lift the inner
        // body's repo tables into this outer root and clear them on the wire.
        let lifted = std::mem::take(&mut batch.scopes);
        self.attach_scope_tables(lifted);
        let handle = self.add_entry(alias, op(batch), true);
        if let Some(names) = names {
            self.kind.keep_body(handle.slot(), names);
        }
        handle
    }

    // ── subscriptions ─────────────────────────────────────────────

    /// Subscribe to table change events.
    pub fn subscribe(&mut self, alias: impl Into<String>, sub: SubscribeOp) -> Handle {
        self.add_entry(alias, BatchOp::Subscribe(sub), true)
    }

    /// Cancel an active subscription.
    pub fn unsubscribe(&mut self, alias: impl Into<String>, sub_id: u64) -> Handle {
        self.add_entry(
            alias,
            BatchOp::Unsubscribe(UnsubscribeOp {
                unsubscribe: sub_id,
            }),
            true,
        )
    }

    // ── escape hatches ────────────────────────────────────────────

    /// Escape hatch: add any `BatchOp` (returned in the response).
    pub fn op(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), true)
    }

    /// Escape hatch: add any `BatchOp` (silent).
    pub fn op_silent(&mut self, alias: impl Into<String>, op: impl IntoBatchOp) -> Handle {
        self.add_entry(alias, op.into_batch_op(), false)
    }

    /// Escape hatch: add any `BatchOp` with explicit ordering dependencies —
    /// the typical case is DDL→DML ordering (e.g. `create_table` then
    /// `insert`) where there is no `$query` data-flow edge to imply it.
    ///
    /// See [`Batch::query_after`] for the rationale.
    pub fn op_after(
        &mut self,
        alias: impl Into<String>,
        op: impl IntoBatchOp,
        after: &[&Handle],
    ) -> Handle {
        self.add_entry_after(alias, op.into_batch_op(), true, after)
    }

    /// Fallible mirror of [`Batch::op`]: build `op` via [`TryIntoBatchOp`] and
    /// add it, returning a typed [`BuilderError`] when a required builder field
    /// was never set. This is the fallible entry method for
    /// [`crate::ddl::AlterSubscriptionBuilder`], which has no dedicated
    /// registration method.
    pub fn try_op(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
    ) -> Result<Handle, BuilderError> {
        let (op, scopes) = op.try_into_declared()?;
        let handle = self.add_entry(alias, op, true);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Fallible mirror of [`Batch::op_silent`]: build `op` via [`TryIntoBatchOp`]
    /// and add it silently, returning a typed [`BuilderError`] when a required
    /// builder field was never set instead of panicking.
    pub fn try_op_silent(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
    ) -> Result<Handle, BuilderError> {
        let (op, scopes) = op.try_into_declared()?;
        let handle = self.add_entry(alias, op, false);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }

    /// Fallible mirror of [`Batch::op_after`]: build `op` via
    /// [`TryIntoBatchOp`] and add it with explicit ordering dependencies.
    pub fn try_op_after(
        &mut self,
        alias: impl Into<String>,
        op: impl TryIntoBatchOp,
        after: &[&Handle],
    ) -> Result<Handle, BuilderError> {
        let (op, scopes) = op.try_into_declared()?;
        let handle = self.add_entry_after(alias, op, true, after);
        self.attach_scope_tables(scopes);
        Ok(handle)
    }
}
