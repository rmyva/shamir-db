//! Placeholder execution-context handles (slice 3 → slice 6 → slice 8b).
//!
//! [`Ctx`] provides access to global variables (process-lifetime, shared
//! across batches), function calls, and database operations.
//! [`Batch`] provides access to the per-batch scratchpad
//! so functions in the same batch can exchange data.
//!
//! The real WASM host-import shims live in [`crate::host_imports`]; the
//! methods here delegate to them. On non-wasm targets the imports panic
//! (they can only be called from inside a WASM module).

/// Execution context available to `#[procedure]` and `#[function]` kinds.
///
/// Scalars (`#[scalar]`) receive one `Params` argument and no injected
/// `Ctx`. Their bodies can construct `Ctx`; this signature restriction is
/// neither a purity guarantee nor a security boundary. Host authorization and
/// configured capabilities still apply.
///
/// # Reachable API
///
/// | Method | Returns | Purpose |
/// |--------|---------|---------|
/// | [`Ctx::db`] | [`Db`](crate::Db) | Database access (tables, queries) |
/// | [`Ctx::call`] | [`Value`](crate::Value) | Invoke another registered function |
/// | [`Ctx::http_fetch`] | [`Result<HttpResponse>`](crate::HttpResponse) | Egress HTTP via allowlist |
/// | [`Ctx::http_get`] | [`Result<HttpResponse>`](crate::HttpResponse) | Convenience GET wrapper |
/// | [`Ctx::http_post`] | [`Result<HttpResponse>`](crate::HttpResponse) | Convenience POST wrapper |
/// | [`Ctx::global_get`] | `Result<Option<Value>>` | Read a process-lifetime global variable |
/// | [`Ctx::global_set`] | `Result<()>` | Write a process-lifetime global variable |
///
/// # Examples
///
/// ```ignore
/// // Database: read all users
/// let users = ctx.db().table("users").query(None)?;
///
/// // Database: get one record by key
/// let rec = ctx.db().table("orders").get(Value::Int(42))?;
///
/// // Database: insert a document
/// ctx.db().table("logs").insert(Value::Map(vec![
///     ("event".into(), Value::Str("login".into())),
/// ]))?;
///
/// // Call another registered function
/// let doubled = ctx.call("double", Value::Map(vec![
///     ("n".into(), Value::Int(5)),
/// ]))?;
///
/// // HTTP egress (subject to allowlist + SSRF guard)
/// let resp = ctx.http_get("https://api.example.com/data")?;
/// let body = resp.body_text();
///
/// // Global variables (process-lifetime, shared across batches)
/// ctx.global_set("counter", Value::Int(1))?;
/// let v = ctx.global_get("counter")?; // Some(Value::Int(1))
/// ```
#[derive(Debug, Clone, Default)]
pub struct Ctx {
    _private: (),
}

impl Ctx {
    /// Construct an empty context.
    pub fn new() -> Self {
        Self { _private: () }
    }

    /// Read a global variable. Returns `Ok(None)` if absent.
    pub fn global_get(&self, key: &str) -> crate::Result<Option<crate::Value>> {
        crate::host_imports::global_get(key)
    }

    /// Set a global variable.
    pub fn global_set(&self, key: &str, value: crate::Value) -> crate::Result<()> {
        crate::host_imports::global_set(key, value)
    }

    /// Invoke another registered function by name.
    ///
    /// `args` must be a `Value::Map` whose entries become the callee's
    /// `Params`. A non-map is rejected locally with `Error::InvalidArgument`;
    /// it is never forwarded to the host.
    ///
    /// # Errors
    /// Returns `InvalidArgument` if `args` is not a map; missing callee,
    /// depth exhaustion and nested failures are reported by the host.
    pub fn call(&self, name: &str, args: crate::Value) -> crate::Result<crate::Value> {
        if !matches!(&args, crate::Value::Map(_)) {
            return Err(crate::Error::invalid_argument(
                "call args must be a Value::Map",
            ));
        }
        crate::host_imports::call(name, args)
    }

    /// Obtain a database access handle for the default repo.
    ///
    /// Must be invoked via `invoke_function_in_db` (which sets up the
    /// gateway); traps if the host didn't provide one.
    ///
    /// ```ignore
    /// ctx.db().table("users").insert(doc)
    /// ctx.db().table("users").query(None)
    /// ```
    pub fn db(&self) -> crate::Db {
        crate::db::Db::new()
    }

    /// Send an HTTP request via the egress gateway (slice 8c).
    ///
    /// The host checks the request against the configured allowlist and
    /// SSRF guard before network I/O. It cuts off each fetch shortly before
    /// the call deadline with a catchable timeout error. Guest execution that
    /// reaches the call deadline is interrupted, which cannot be caught. Missing
    /// egress configuration still traps.
    ///
    /// # Wire envelope
    ///
    /// The host returns `Value::List([Bool, payload])`:
    /// - `[true, { status, headers, body }]` → `Ok(HttpResponse)`
    /// - `[false, "error message"]` → `Err(Error)`
    pub fn http_fetch(&self, req: crate::HttpRequest) -> crate::Result<crate::HttpResponse> {
        let raw = crate::host_imports::http_fetch(&req.try_to_value()?)?;
        crate::http::decode_fetch_envelope(&raw)
    }

    /// Convenience: HTTP GET the given URL and return the response.
    pub fn http_get(&self, url: &str) -> crate::Result<crate::HttpResponse> {
        self.http_fetch(crate::HttpRequest::get(url))
    }

    /// Convenience: HTTP POST the given body to the URL and return the response.
    pub fn http_post(&self, url: &str, body: Vec<u8>) -> crate::Result<crate::HttpResponse> {
        self.http_fetch(crate::HttpRequest::post(url, body))
    }
}

/// The batch the function executes within.
///
/// Functions executing inside the same batch exchange intermediate values
/// through this scratchpad. The `new()` constructor creates a fresh batch
/// for backward compat on the host target.
#[derive(Debug, Clone, Default)]
pub struct Batch {
    _private: (),
}

impl Batch {
    /// Construct an empty batch view.
    pub fn new() -> Self {
        Self { _private: () }
    }

    /// Write a value into the batch scratchpad.
    pub fn put(&self, key: &str, value: crate::Value) -> crate::Result<()> {
        crate::host_imports::batch_put(key, value)
    }

    /// Read a value from the batch scratchpad. Returns `Ok(None)` if absent.
    pub fn get(&self, key: &str) -> crate::Result<Option<crate::Value>> {
        crate::host_imports::batch_get(key)
    }
}
