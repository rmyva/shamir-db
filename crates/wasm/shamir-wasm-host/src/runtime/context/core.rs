//! Execution-context handles for the function engine.
//!
//! Slice 1 kept these minimal; slice 5 adds the real bodies:
//!
//! * [`FnCtx`] carries database-global variables (process-lifetime, shared
//!   across batches) via [`GlobalVars`].
//! * [`FnBatch`] carries a per-batch scratchpad ([`BatchContext`]) so
//!   operations/functions in one batch can leave traces for each other.
//!
//! The `new()` constructors remain and produce usable standalone contexts
//! (fresh empty stores), preserving back-compat with every call site that
//! existed when these were placeholder structs.
//!
//! Database-access helpers (`db()`, `repo()`, `store()`) arrive in a later
//! slice.

#[cfg(test)]
use crate::wasm::FuelObserver;
use shamir_collections::{TFxSet, THasher};
use shamir_types::access::Actor;
use shamir_types::types::value::QueryValue;
use std::sync::atomic::{
    AtomicUsize,
    Ordering::{AcqRel, Acquire},
};
use std::sync::Arc;

use super::super::error::FnResult;
use super::super::params::Params;
use super::super::registry::{ActiveCallPath, FunctionRegistry, StoredCallResolver};
use super::globals::{GlobalVars, GlobalsQuota, GlobalsQuotaError};
use crate::gateway::db_gateway::DbGateway;
use crate::gateway::net_gateway::NetGateway;

// ── BatchContext ──────────────────────────────────────────────────────

/// Per-batch shared scratchpad.
///
/// Functions executing inside the same batch exchange intermediate values
/// through this map. Wrapped in `Arc` so all functions in the batch share
/// one instance while the `FnBatch` handle is cloned freely.
///
/// Uses `scc::HashMap` (lock-free, CAS-based) per the engine concurrency
/// invariants — no `std::sync::Mutex` / `RwLock` / `parking_lot`.
pub struct BatchContext {
    data: scc::HashMap<String, QueryValue, THasher>,
    /// Charges of guest writes ([`BatchContext::try_put`]) only.
    entries: AtomicUsize,
    bytes: AtomicUsize,
    costs: scc::HashMap<String, usize, THasher>,
    quota: GlobalsQuota,
}

impl BatchContext {
    /// Create an empty batch context.
    pub fn new() -> Self {
        Self::with_quota(GlobalsQuota::default())
    }

    /// An empty batch context whose guest writes are bounded by `quota`.
    pub fn with_quota(quota: GlobalsQuota) -> Self {
        Self {
            data: scc::HashMap::with_hasher(THasher::default()),
            entries: AtomicUsize::new(0),
            bytes: AtomicUsize::new(0),
            costs: scc::HashMap::with_hasher(THasher::default()),
            quota,
        }
    }

    pub fn quota(&self) -> GlobalsQuota {
        self.quota
    }

    /// Guest write under the quota; `encoded_len` is the size of the value.
    /// Replacing a key is charged for the difference.
    pub fn try_put(
        &self,
        key: String,
        value: QueryValue,
        encoded_len: usize,
    ) -> Result<(), GlobalsQuotaError> {
        let quota = self.quota;
        if encoded_len > quota.max_value_bytes {
            return Err(GlobalsQuotaError::ValueTooLarge {
                len: encoded_len,
                max: quota.max_value_bytes,
            });
        }
        let cost = key.len().saturating_add(encoded_len);
        // The entry guard serialises writers of one key.
        let entry = self.costs.entry_sync(key.clone());
        let (old, fresh) = match &entry {
            scc::hash_map::Entry::Occupied(e) => (*e.get(), 0),
            scc::hash_map::Entry::Vacant(_) => (0, 1),
        };
        self.entries
            .fetch_update(AcqRel, Acquire, |n| {
                Some(n + fresh).filter(|n| *n <= quota.max_entries)
            })
            .map_err(|_| GlobalsQuotaError::Entries {
                max: quota.max_entries,
            })?;
        if self
            .bytes
            .fetch_update(AcqRel, Acquire, |n| {
                Some(n.saturating_sub(old).saturating_add(cost)).filter(|n| *n <= quota.max_bytes)
            })
            .is_err()
        {
            self.entries.fetch_sub(fresh, AcqRel);
            return Err(GlobalsQuotaError::Bytes {
                max: quota.max_bytes,
            });
        }
        match entry {
            scc::hash_map::Entry::Occupied(mut e) => *e.get_mut() = cost,
            scc::hash_map::Entry::Vacant(e) => {
                e.insert_entry(cost);
            }
        }
        self.put(key, value);
        Ok(())
    }

    /// Insert or replace a value.
    pub fn put(&self, key: impl Into<String>, value: QueryValue) {
        let key = key.into();
        match self.data.entry_sync(key) {
            scc::hash_map::Entry::Occupied(mut occupied) => *occupied.get_mut() = value,
            scc::hash_map::Entry::Vacant(vacant) => {
                vacant.insert_entry(value);
            }
        }
    }

    /// Read a value (cloned out). Returns `None` if absent.
    pub fn get(&self, key: &str) -> Option<QueryValue> {
        self.data.read_sync(key, |_, v| v.clone())
    }

    /// Whether the key exists.
    pub fn contains(&self, key: &str) -> bool {
        self.data.contains_sync(key)
    }

    /// All keys (snapshot).
    pub fn keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.data.iter_sync(|k, _| {
            out.push(k.clone());
            true
        });
        out
    }

    /// Number of entries.
    #[allow(clippy::disallowed_methods)] // O(N) ack: cardinality accessor, off hot path
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Whether the context is empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Atomically read-modify-write a key using scc's entry API.
    ///
    /// The closure receives the current value (`None` if absent) and must
    /// return the new value. The entry is held for the duration of the
    /// closure, so concurrent updates to the same key do not race.
    pub fn update<F: FnOnce(Option<QueryValue>) -> QueryValue>(
        &self,
        key: &str,
        f: F,
    ) -> QueryValue {
        match self.data.entry_sync(key.to_string()) {
            scc::hash_map::Entry::Occupied(mut occ) => {
                let old = occ.get().clone();
                let new = f(Some(old));
                *occ.get_mut() = new.clone();
                new
            }
            scc::hash_map::Entry::Vacant(vac) => {
                let new = f(None);
                vac.insert_entry(new.clone());
                new
            }
        }
    }

    /// Atomic integer increment: missing/non-Int treated as 0.
    ///
    /// Returns the new value after adding `delta`.
    pub fn incr(&self, key: &str, delta: i64) -> i64 {
        let new = self.update(key, |old| match old {
            Some(QueryValue::Int(n)) => QueryValue::Int(n + delta),
            _ => QueryValue::Int(delta),
        });
        match new {
            QueryValue::Int(n) => n,
            _ => unreachable!(),
        }
    }
}

impl std::fmt::Debug for BatchContext {
    #[allow(clippy::disallowed_methods)] // O(N) ack: Debug formatting, off hot path
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatchContext")
            .field("len", &self.data.len())
            .finish()
    }
}

impl Default for BatchContext {
    fn default() -> Self {
        Self::new()
    }
}

// ── FnCtx ─────────────────────────────────────────────────────────────

/// Access to the DBMS on the current transaction.
///
/// Carries database-global variables shared across all batches for the
/// lifetime of the database process. The `new()` constructor creates a
/// fresh standalone context (empty globals) for backward compatibility.
///
/// Slice 8a adds an optional [`FunctionRegistry`] gateway and a recursion
/// depth counter so a function can call another registered function via
/// `ctx.call` while bounding the call-stack depth.
///
/// Slice 8b adds an optional [`DbGateway`] and a default `repo` so a
/// function can read/write database tables via `ctx.db().table(...)`.
/// When the gateway is `None`, db host imports trap with a clear error.
///
/// Slice 9 adds `secret_grants` — the list of `env.*` variable names the
/// function is allowed to read. This is enforced at the WASM host-import
/// boundary: the `global_get` host import returns absent for `env.X` when
/// `X` is not in `secret_grants` (see `wasm/bindings/globals.rs`). The
/// native Rust `FnCtx::global_get` performs NO secret-grant filtering and
/// is for trusted native callers; non-`env.` globals are ungated.
///
/// Runtime binding identity is opaque to consumers and remains stable across
/// artifact replacement and registry rename for the same registered binding.
#[derive(Clone)]
pub struct FnCtx {
    globals: Arc<GlobalVars>,
    registry: Option<Arc<FunctionRegistry>>,
    stored_call_resolver: Option<Arc<dyn StoredCallResolver>>,
    active_call_path: ActiveCallPath,
    definer_owner: Option<Actor>,
    depth: u32,
    depth_limit: u32,
    db: Option<Arc<dyn DbGateway>>,
    repo: String,
    db_name: Option<String>,
    net: Option<Arc<dyn NetGateway>>,
    secret_grants: Arc<TFxSet<String>>,
    actor: Actor,
    /// Takes a place of the validator reserve instead of a function's.
    validator: bool,
    /// Shared FREE-capacity pool of the exclusive fuel-lease accounting
    /// (P0.1): consumption leaves the pool at reservation time; unused fuel
    /// is refunded on settlement. NOT "remaining fuel including outstanding
    /// Store leases".
    fuel_budget: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// Absolute Tokio deadline shared by this invocation's descendants.
    http_deadline: Option<tokio::time::Instant>,
    /// Test-only observability of the fuel-lease protocol (P0.1), threaded
    /// parent→child exactly like the fuel pool itself.
    #[cfg(test)]
    fuel_observer: Option<Arc<FuelObserver>>,
}

impl FnCtx {
    /// Default recursion depth limit.
    pub const DEFAULT_DEPTH_LIMIT: u32 = 32;

    /// Construct a context with fresh empty globals (standalone / back-compat).
    pub fn new() -> Self {
        Self {
            globals: Arc::new(GlobalVars::new()),
            registry: None,
            stored_call_resolver: None,
            active_call_path: ActiveCallPath::default(),
            definer_owner: None,
            depth: 0,
            depth_limit: Self::DEFAULT_DEPTH_LIMIT,
            db: None,
            repo: String::new(),
            db_name: None,
            net: None,
            secret_grants: Arc::new(TFxSet::default()),
            actor: Actor::System,
            validator: false,
            fuel_budget: None,
            http_deadline: None,
            #[cfg(test)]
            fuel_observer: None,
        }
    }

    /// Construct a context wrapping existing globals.
    pub fn with_globals(globals: Arc<GlobalVars>) -> Self {
        Self {
            globals,
            registry: None,
            stored_call_resolver: None,
            active_call_path: ActiveCallPath::default(),
            definer_owner: None,
            depth: 0,
            depth_limit: Self::DEFAULT_DEPTH_LIMIT,
            db: None,
            repo: String::new(),
            db_name: None,
            net: None,
            secret_grants: Arc::new(TFxSet::default()),
            actor: Actor::System,
            validator: false,
            fuel_budget: None,
            http_deadline: None,
            #[cfg(test)]
            fuel_observer: None,
        }
    }

    /// Builder: attach a function registry (call gateway).
    pub fn with_registry(mut self, registry: Arc<FunctionRegistry>) -> Self {
        self.registry = Some(registry);
        self
    }

    /// Contexts without a resolver use registry fallback; that unchecked path is only for
    /// catalogue-free host use. Production contexts must attach their catalogue resolver.
    pub fn with_stored_call_resolver(mut self, resolver: Arc<dyn StoredCallResolver>) -> Self {
        self.stored_call_resolver = Some(resolver);
        self
    }

    /// Invoke another stored function. Without a catalogue resolver, the registry fallback is
    /// unchecked and only valid for catalogue-free host-only contexts; production contexts
    /// must attach their catalogue resolver.
    pub async fn call_stored(
        &self,
        name: &str,
        batch: &FnBatch,
        params: &Params,
    ) -> FnResult<QueryValue> {
        if self.active_call_path.len() == 0 {
            if self
                .registry
                .as_ref()
                .is_some_and(|registry| registry.is_catalogue_bound())
            {
                return Err(crate::runtime::error::FunctionError::Compute(
                    "catalogue-bound stored call requires a captured root invocation".into(),
                ));
            }
            if self.stored_call_resolver.is_some() {
                return Err(crate::runtime::error::FunctionError::Compute(
                    "catalogue-backed stored call requires a captured root invocation".into(),
                ));
            }
            let root = self.with_call_path(ActiveCallPath::standalone_root());
            super::super::registry::dispatch_stored_call(&root, name, batch, params).await
        } else {
            super::super::registry::dispatch_stored_call(self, name, batch, params).await
        }
    }

    /// Invoke a stored function only when the resolver confirms its exact signature.
    /// This route never falls back to registry resolution.
    pub async fn call_stored_checked(
        &self,
        name: &str,
        expected_signature: &[u8],
        batch: &FnBatch,
        params: &Params,
    ) -> FnResult<QueryValue> {
        if self.active_call_path.len() == 0 || self.stored_call_resolver.is_none() {
            return Err(crate::runtime::error::FunctionError::Compute(
                "checked stored call requires a captured root invocation and catalogue resolver"
                    .into(),
            ));
        }
        super::super::registry::dispatch_stored_call_with_signature(
            self,
            name,
            Some(expected_signature),
            batch,
            params,
        )
        .await
    }

    pub(crate) fn with_call_runtime(
        mut self,
        resolver: Option<Arc<dyn StoredCallResolver>>,
        path: ActiveCallPath,
        definer_owner: Option<Actor>,
    ) -> Self {
        self.stored_call_resolver = resolver;
        self.active_call_path = path;
        self.definer_owner = definer_owner;
        self
    }

    pub(crate) fn with_call_path(&self, path: ActiveCallPath) -> Self {
        let mut child = self.clone();
        child.active_call_path = path;
        child
    }

    pub(crate) fn stored_call_resolver(&self) -> Option<&Arc<dyn StoredCallResolver>> {
        self.stored_call_resolver.as_ref()
    }

    pub(crate) fn active_call_path(&self) -> &ActiveCallPath {
        &self.active_call_path
    }

    pub(crate) fn with_call_child_runtime(
        mut self,
        parent: &FnCtx,
        depth: u32,
        path: ActiveCallPath,
        definer_owner: Option<Actor>,
    ) -> Self {
        self.globals = parent.globals.clone();
        self.registry = parent.registry.clone();
        self.stored_call_resolver = parent.stored_call_resolver.clone();
        self.depth = depth;
        self.depth_limit = parent.depth_limit;
        self.fuel_budget = parent.fuel_budget.clone();
        self.http_deadline = parent.http_deadline;
        self.active_call_path = path;
        self.definer_owner = definer_owner;
        #[cfg(test)]
        {
            self.fuel_observer = parent.fuel_observer.clone();
        }
        self
    }

    /// Builder: retain the current function's owner when it is a Definer.
    pub fn with_definer_owner(mut self, owner: Option<Actor>) -> Self {
        self.definer_owner = owner;
        self
    }

    pub fn definer_owner(&self) -> Option<&Actor> {
        self.definer_owner.as_ref()
    }

    /// Clear inherited caller resources before a resolver builds target capabilities.
    pub fn without_target_capabilities(mut self) -> Self {
        self.db = None;
        self.repo.clear();
        self.db_name = None;
        self.net = None;
        self.secret_grants = Arc::new(TFxSet::default());
        self.registry = None;
        self.stored_call_resolver = None;
        self.definer_owner = None;
        self
    }

    /// Builder: set the current recursion depth.
    pub fn with_depth(mut self, depth: u32) -> Self {
        self.depth = depth;
        self
    }

    /// Builder: set the recursion depth limit.
    pub fn with_depth_limit(mut self, limit: u32) -> Self {
        self.depth_limit = limit;
        self
    }

    /// Builder: attach a DB gateway and default repo name.
    ///
    /// The gateway routes `ctx.db().table(...)` calls through
    /// `ShamirDb::execute`. `repo` is the function's home repo (used as the
    /// default repo in all db host imports unless overridden).
    pub fn with_db(mut self, gateway: Arc<dyn DbGateway>, repo: String) -> Self {
        self.db = Some(gateway);
        self.repo = repo;
        self
    }

    /// Builder: name the database scope for telemetry (the metrics `db`
    /// label). Optional — absent for context-less invocations.
    pub fn with_db_name(mut self, name: impl Into<String>) -> Self {
        self.db_name = Some(name.into());
        self
    }

    /// Builder: attach a network gateway for HTTP egress (slice 8c).
    ///
    /// The gateway routes `ctx.http_fetch(req)` calls through the
    /// `NetGateway` implementation (e.g. `HttpNetGateway`).
    pub fn with_net(mut self, gateway: Arc<dyn NetGateway>) -> Self {
        self.net = Some(gateway);
        self
    }

    /// Builder: set the secret grants for `env.*` global reads (slice 9).
    ///
    /// These grants are enforced at the WASM host-import boundary (`global_get`
    /// host import): only env variable names listed here can be read by a guest
    /// via an `env.`-prefixed key. The native Rust `FnCtx::global_get` does NOT
    /// filter on grants. Non-`env.` globals are ungated.
    pub fn with_secret_grants(mut self, grants: impl IntoIterator<Item = String>) -> Self {
        self.secret_grants = Arc::new(grants.into_iter().collect());
        self
    }

    pub(crate) fn with_shared_secret_grants(mut self, grants: Arc<TFxSet<String>>) -> Self {
        self.secret_grants = grants;
        self
    }

    /// Builder: this invocation validates a write.
    pub fn as_validator(mut self) -> Self {
        self.validator = true;
        self
    }

    pub(crate) fn is_validator(&self) -> bool {
        self.validator
    }

    /// Builder: set the actor that initiated this invocation (R2).
    pub fn with_actor(mut self, actor: Actor) -> Self {
        self.actor = actor;
        self
    }

    /// Builder: attach a shared aggregate fuel-budget counter (task #612).
    /// Used internally by `host_call.rs` to thread the SAME counter into a
    /// nested call's `FnCtx` — do not call this from outside `shamir-wasm-host`.
    pub(crate) fn with_fuel_budget(mut self, budget: Arc<std::sync::atomic::AtomicU64>) -> Self {
        self.fuel_budget = Some(budget);
        self
    }

    /// The aggregate fuel-budget counter, if one has been seeded (always
    /// `Some` once a top-level `WasmFunction::call` has run at least once
    /// for this ctx chain).
    pub(crate) fn fuel_budget(&self) -> Option<&Arc<std::sync::atomic::AtomicU64>> {
        self.fuel_budget.as_ref()
    }

    pub(crate) fn with_http_deadline(mut self, deadline: Option<tokio::time::Instant>) -> Self {
        self.http_deadline = match (self.http_deadline, deadline) {
            (Some(parent), Some(child)) => Some(parent.min(child)),
            (Some(parent), None) => Some(parent),
            (None, child) => child,
        };
        self
    }

    pub(crate) fn http_deadline(&self) -> Option<tokio::time::Instant> {
        self.http_deadline
    }

    /// Test-only: attach the per-invocation fuel-lease observer, threaded
    /// into every nested child `FnCtx` by `host_call`.
    #[cfg(test)]
    pub(crate) fn with_fuel_observer(mut self, observer: Arc<FuelObserver>) -> Self {
        self.fuel_observer = Some(observer);
        self
    }

    /// Test-only: the per-invocation fuel-lease observer, if attached.
    #[cfg(test)]
    pub(crate) fn fuel_observer(&self) -> Option<&Arc<FuelObserver>> {
        self.fuel_observer.as_ref()
    }

    /// The actor that initiated this invocation.
    pub fn actor(&self) -> &Actor {
        &self.actor
    }

    /// Read a global variable (cloned out). Performs NO secret-grant
    /// filtering — `secret_grants` are enforced only at the WASM host-import
    /// boundary; this API is for trusted native callers.
    pub fn global_get(&self, key: &str) -> Option<QueryValue> {
        self.globals.get(key)
    }

    /// Set a global variable.
    pub fn global_set(&self, key: impl Into<String>, value: QueryValue) {
        self.globals.set(key, value);
    }

    /// Remove a global variable. Returns `true` if it existed.
    pub fn global_remove(&self, key: &str) -> bool {
        self.globals.remove(key)
    }

    /// All global variable keys (snapshot).
    pub fn global_keys(&self) -> Vec<String> {
        self.globals.keys()
    }

    /// Access the underlying globals store.
    pub fn globals(&self) -> &Arc<GlobalVars> {
        &self.globals
    }

    /// Access the optional function registry (call gateway).
    pub fn registry(&self) -> Option<&Arc<FunctionRegistry>> {
        self.registry.as_ref()
    }

    /// Current recursion depth.
    pub fn depth(&self) -> u32 {
        self.depth
    }

    /// Recursion depth limit.
    pub fn depth_limit(&self) -> u32 {
        self.depth_limit
    }

    /// Access the optional DB gateway.
    pub fn db_gateway(&self) -> Option<&Arc<dyn DbGateway>> {
        self.db.as_ref()
    }

    /// Access the optional network gateway.
    pub fn net_gateway(&self) -> Option<&Arc<dyn NetGateway>> {
        self.net.as_ref()
    }

    /// The secret grants for `env.*` global reads.
    pub fn secret_grants(&self) -> &Arc<TFxSet<String>> {
        &self.secret_grants
    }

    /// The default repository for DB operations.
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// Database scope name for telemetry, when the invocation has one.
    pub fn db_name(&self) -> Option<&str> {
        self.db_name.as_deref()
    }

    /// Atomic integer increment on a global variable.
    ///
    /// Missing/non-Int treated as 0. Returns the new value.
    pub fn global_incr(&self, key: &str, delta: i64) -> i64 {
        self.globals.incr(key, delta)
    }

    /// Atomic read-modify-write on a global variable.
    pub fn global_update<F: FnOnce(Option<QueryValue>) -> QueryValue>(
        &self,
        key: &str,
        f: F,
    ) -> QueryValue {
        self.globals.update(key, f)
    }
}

impl std::fmt::Debug for FnCtx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FnCtx")
            .field("depth", &self.depth)
            .field("depth_limit", &self.depth_limit)
            .field("has_registry", &self.registry.is_some())
            .field("has_db", &self.db.is_some())
            .field("repo", &self.repo)
            .field("has_net", &self.net.is_some())
            .field("secret_grants_len", &self.secret_grants.len())
            .finish()
    }
}

impl Default for FnCtx {
    fn default() -> Self {
        Self::new()
    }
}

// ── FnBatch ───────────────────────────────────────────────────────────

/// The batch the function executes within — read aliases, append ops,
/// and a per-batch scratchpad for inter-function data exchange.
///
/// The `new()` constructor creates a fresh standalone batch (empty context)
/// for backward compatibility.
#[derive(Debug, Clone)]
pub struct FnBatch {
    context: Arc<BatchContext>,
}

impl FnBatch {
    /// Construct a batch with a fresh empty context (standalone / back-compat).
    pub fn new() -> Self {
        Self {
            context: Arc::new(BatchContext::new()),
        }
    }

    /// Construct a batch wrapping an existing batch context.
    pub fn with_context(context: Arc<BatchContext>) -> Self {
        Self { context }
    }

    /// Write a value into the batch scratchpad.
    pub fn put(&self, key: impl Into<String>, value: QueryValue) {
        self.context.put(key, value);
    }

    /// Read a value from the batch scratchpad (cloned out).
    pub fn get(&self, key: &str) -> Option<QueryValue> {
        self.context.get(key)
    }

    /// All scratchpad keys (snapshot).
    pub fn keys(&self) -> Vec<String> {
        self.context.keys()
    }

    /// Whether the key exists in the scratchpad.
    pub fn contains(&self, key: &str) -> bool {
        self.context.contains(key)
    }

    /// Access the underlying batch context.
    pub fn context(&self) -> &Arc<BatchContext> {
        &self.context
    }
}

impl Default for FnBatch {
    fn default() -> Self {
        Self::new()
    }
}
