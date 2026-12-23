//! Database gateway trait for WASM function read/write access (slice 8b).
//!
//! A [`DbGateway`] is the async boundary between the WASM host-import layer
//! and the real database engine. Functions call `ctx.db().table("t").get(...)`
//! etc., which bottom out in one of these trait methods.
//!
//! # Autocommit semantics (current slice)
//!
//! Each `get` / `insert` / `query` call builds a **single-op `BatchRequest`**
//! and routes it through `ShamirDb::execute`. The batch executor commits
//! independently per call — there is **no enclosing transaction** shared
//! across sequential gateway calls from the same function.
//!
//! This means a function that does `insert(a); insert(b)` performs two
//! autocommitted writes. If the second fails, `a` is already persisted.
//!
//! # Deferred: full-transaction integration
//!
//! When functions execute as batch ops (i.e. the function is invoked from
//! *within* a `ShamirDb::execute` call), the gateway should inherit the
//! batch's transaction and provide read-your-own-writes (RYOW) / SSI
//! isolation. That requires:
//!
//! 1. Passing the current `TxContext` through `FnCtx` / `HostState`.
//! 2. Routing gateway ops through the same transaction rather than
//!    opening new ones via `execute`.
//! 3. Re-entrancy guard: a function called from inside `execute` must not
//!    recursively call `execute` for DDL ops (it would deadlock on the
//!    batch planner lock).
//!
//! Until then, functions invoked standalone (via `invoke_function_in_db`)
//! use autocommit-per-op, which is correct and sufficient for this slice.

use async_trait::async_trait;
use shamir_types::types::value::QueryValue;

/// Typed error for [`DbGateway`]. Replaces stringly-typed errors so callers
/// can classify failures.
#[derive(Debug, thiserror::Error)]
pub enum DbGatewayError {
    /// The requested table/record does not exist.
    #[error("db gateway: not found: {message}")]
    NotFound {
        message: String,
        code: Option<String>,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// The effective actor lacks permission for the operation.
    #[error("db gateway: permission denied: {message}")]
    Permission {
        message: String,
        code: Option<String>,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// Execution failure with only a human-readable message.
    #[error("db gateway: execution failed: {0}")]
    Execution(String),
    /// Execution failure retaining its underlying error.
    #[error("db gateway: execution failed: {message}")]
    ExecutionSource {
        message: String,
        code: Option<String>,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl DbGatewayError {
    /// Stable, server-minted code of this failure, when the gateway has one.
    pub(crate) fn code(&self) -> Option<&str> {
        match self {
            DbGatewayError::NotFound { code, .. }
            | DbGatewayError::Permission { code, .. }
            | DbGatewayError::ExecutionSource { code, .. } => code.as_deref(),
            DbGatewayError::Execution(_) => None,
        }
    }
}

/// Async gateway that lets a WASM function read/write database tables.
///
/// Implemented once in the `shamir-db` crate (`FacadeDbGateway`) by routing
/// through `ShamirDb::execute`. The WASM host-import layer holds an
/// `Option<Arc<dyn DbGateway>>` — `None` means the function was invoked
/// without DB access (e.g. `invoke_function` without `_in_db`), and any
/// `db_*` host import traps with a clear error.
///
/// # Key convention for `get`
///
/// `get` receives a `key: QueryValue` which must be a `Value::Map` whose
/// entries are the primary-key field(s) of the target record. For a table
/// with a single `id` field: `Value::Map([("id", Value::Int(1))])`.
/// The gateway converts this map into a conjunction of `Eq` filters
/// (`{op: "and", filters: [{op: "eq", field: ["id"], value: 1}]}`).
///
/// If the key is a scalar (e.g. `Value::Int(1)`), the gateway treats it
/// as a filter on a default `"id"` field.
#[async_trait]
pub trait DbGateway: Send + Sync {
    /// Read a single record by key. Returns `None` if no record matches.
    ///
    /// See [key convention][self] above.
    async fn get(
        &self,
        repo: &str,
        table: &str,
        key: QueryValue,
    ) -> Result<Option<QueryValue>, DbGatewayError>;

    /// Insert a document. The `doc` must be a `Value::Map`. Returns the
    /// stored record (as returned by the batch executor).
    async fn insert(
        &self,
        repo: &str,
        table: &str,
        doc: QueryValue,
    ) -> Result<QueryValue, DbGatewayError>;

    /// Query records with an optional filter. `filter = None` means "all
    /// records". Returns zero or more records.
    async fn query(
        &self,
        repo: &str,
        table: &str,
        filter: Option<QueryValue>,
    ) -> Result<Vec<QueryValue>, DbGatewayError>;

    /// Execute a full msgpack-encoded `BatchRequest`, returning the
    /// msgpack-encoded `BatchResponse`. The general form of
    /// get/insert/query: the guest describes a complete batch with the
    /// query builder and the host runs it through the same executor a wire
    /// client uses, AS the function's effective actor. Inherits the
    /// autocommit-per-call semantics documented above.
    async fn execute(&self, request: &[u8]) -> Result<Vec<u8>, DbGatewayError>;

    // ── Field dictionary imports (fkw4, design field-id-wasm-guest §2) ──
    //
    // Every method returns the encoded reply PAYLOAD bytes: the
    // BatchOp-60 snapshot shape `{1: Inc(BIN16), 2: W, 3: [[F, name]…]}`.
    // The import bindings wrap failures as flat numeric `WireFault`
    // replies (member `{0: code}`), so the guest never sees trap text on
    // the dictionary path. Defaults fail closed so a gateway that does
    // not implement the dictionary path fails only at its first
    // dictionary call (lane 7 mocks implement all three).

    /// Encoded dictionary snapshot of `repo` (read sufficient; never mints).
    async fn dictionary(&self, _repo: &str) -> Result<Vec<u8>, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "db_dictionary: dictionary snapshot not supported by this gateway".into(),
        ))
    }

    /// Mint ids for the new field spellings in `names_blob` (msgpack array
    /// of UTF-8 names, deduplicated by the caller). Only the server mints;
    /// read-only principals fail closed.
    async fn touch_fields(
        &self,
        _repo: &str,
        _names_blob: &[u8],
    ) -> Result<Vec<u8>, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "db_touch_fields: field touch not supported by this gateway".into(),
        ))
    }

    /// Encoded snapshot entries with id > `since` from the live dictionary.
    async fn refresh(&self, _repo: &str, _since: u64) -> Result<Vec<u8>, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "db_refresh: dictionary refresh not supported by this gateway".into(),
        ))
    }
}
