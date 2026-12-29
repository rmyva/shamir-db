use shamir_query_types::admin::{
    AlterFunctionOp, CheckFunctionOp, CheckFunctionSpec, CreateFunctionFolderOp, CreateFunctionOp,
    DescribeFunctionOp, DropFunctionOp, ExportFunctionOp, RenameFunctionFolderOp, RenameFunctionOp,
};
use shamir_query_types::batch::BatchOp;

use crate::batch::TryIntoBatchOp;
use crate::write::BuilderError;

/// Create (or replace) a stored function. Returns a builder for source/wasm.
pub fn create_function(name: impl Into<String>) -> CreateFunction {
    CreateFunction {
        name: name.into(),
        source: None,
        wasm: None,
        replace: false,
        visibility: None,
        security: None,
        secret_grants: Vec::new(),
        net_grants: Vec::new(),
        lang: None,
        optimize: None,
        hmac: None,
    }
}

/// Builder for [`CreateFunctionOp`].
pub struct CreateFunction {
    name: String,
    source: Option<String>,
    wasm: Option<String>,
    replace: bool,
    visibility: Option<String>,
    security: Option<String>,
    secret_grants: Vec<String>,
    net_grants: Vec<String>,
    lang: Option<String>,
    optimize: Option<String>,
    hmac: Option<String>,
}

impl CreateFunction {
    /// Set the `shamir` source code to compile in-process. The first
    /// argument is the source language; only `"shamir"` is accepted (other
    /// values, e.g. `"rust"`, are refused server-side with guidance to
    /// build the module as wasm and upload it via `.wasm(...)`).
    pub fn source(mut self, lang: impl Into<String>, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self.lang = Some(lang.into());
        self
    }

    /// Set the pre-compiled WASM bytes (base64-encoded).
    pub fn wasm(mut self, wasm: impl Into<String>) -> Self {
        self.wasm = Some(wasm.into());
        self
    }

    /// Enable replace-if-exists semantics.
    pub fn replace(mut self) -> Self {
        self.replace = true;
        self
    }

    /// Set the function visibility (`"public"` or `"private"`).
    /// Absent → `Visibility::Private` (the historical default).
    pub fn visibility(mut self, visibility: impl Into<String>) -> Self {
        self.visibility = Some(visibility.into());
        self
    }

    /// Set the security mode (`"invoker"` or `"definer"`).
    /// Absent → `Security::Invoker`. Setting `"definer"` requires an `hmac` tag.
    pub fn security(mut self, security: impl Into<String>) -> Self {
        self.security = Some(security.into());
        self
    }

    /// Set the OS-seeded env-var secret grants. Non-empty requires BOTH
    /// `Manage(Root)` AND an `hmac` tag.
    pub fn secret_grants(mut self, grants: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.secret_grants = grants.into_iter().map(Into::into).collect();
        self
    }

    /// Set the egress allowlist for this function, intersected with the
    /// DB-wide `net_allowlist` (can only narrow, never exceed the DB
    /// ceiling). Absent/empty means NO egress for this function (task
    /// #609 — matches `secret_grants`'s restrictive-by-default precedent).
    pub fn net_grants(mut self, grants: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.net_grants = grants.into_iter().map(Into::into).collect();
        self
    }

    /// Override the language (`"wasm" | "shamir"`). Kept for
    /// wasm-tagged overrides/tests; `.source(lang, source)` sets `lang`
    /// itself, and `"wasm"` is legal only alongside `.wasm(...)`.
    ///
    /// ```text
    /// create_function("f").wasm("AQ==").lang("wasm")
    /// ```
    pub fn lang(mut self, lang: impl Into<String>) -> Self {
        self.lang = Some(lang.into());
        self
    }

    /// Set the optimization mode (`"auto" | "now" | "never"`). Absent
    /// means `"auto"`.
    ///
    /// ```text
    /// create_function("f")
    ///     .source("shamir", "@entry scalar f() -> i64 { return 5; }")
    ///     .optimize("never")
    /// ```
    pub fn optimize(mut self, optimize: impl Into<String>) -> Self {
        self.optimize = Some(optimize.into());
        self
    }

    /// Attach the hex-encoded HMAC tag.
    /// canonical = the complete CreateFunctionOp v2 DTO except `hmac`.
    /// Required iff `security == "definer"`, `replace` is true, or `secret_grants` is non-empty.
    pub fn hmac(mut self, hmac: impl Into<String>) -> Self {
        self.hmac = Some(hmac.into());
        self
    }

    /// Finalize into a [`BatchOp`].
    ///
    /// Fails with [`BuilderError::MissingHmac`] when the op is conditionally
    /// gated (`security == "definer"`, `replace`, or non-empty
    /// `secret_grants`) and no `.hmac(tag)` was attached, and with
    /// [`BuilderError::InvalidFunctionLang`] when `lang == "wasm"` is set
    /// without `.wasm(..)`.
    pub fn build(self) -> Result<BatchOp, BuilderError> {
        if self.lang.as_deref() == Some("wasm") && self.wasm.is_none() {
            return Err(BuilderError::InvalidFunctionLang);
        }
        let gated = self.security.as_deref() == Some("definer")
            || self.replace
            || !self.secret_grants.is_empty();
        if gated && self.hmac.is_none() {
            return Err(BuilderError::MissingHmac);
        }
        Ok(BatchOp::CreateFunction(CreateFunctionOp {
            create_function: self.name,
            source: self.source,
            wasm: self.wasm,
            replace: self.replace,
            visibility: self.visibility,
            security: self.security,
            secret_grants: self.secret_grants,
            net_grants: self.net_grants,
            lang: self.lang,
            optimize: self.optimize,
            hmac: self.hmac,
        }))
    }
}

impl TryIntoBatchOp for CreateFunction {
    fn try_into_batch_op(self) -> Result<BatchOp, BuilderError> {
        self.build()
    }
}

/// Drop a stored function by name. Returns a builder for optional flags.
/// HMAC-gated (see [`DropFunction::hmac`]).
pub fn drop_function(name: impl Into<String>) -> DropFunction {
    DropFunction {
        name: name.into(),
        if_exists: false,
        hmac: None,
    }
}

/// Builder for [`DropFunctionOp`].
pub struct DropFunction {
    name: String,
    if_exists: bool,
    hmac: Option<String>,
}

impl DropFunction {
    /// Enable `IF EXISTS` semantics: dropping a non-existent function is
    /// a silent no-op (`existed: false`) instead of an error.
    pub fn if_exists(mut self) -> Self {
        self.if_exists = true;
        self
    }

    /// Attach the hex-encoded HMAC tag. Required — the server rejects the
    /// op with `hmac_required` otherwise.
    pub fn hmac(mut self, hmac: impl Into<String>) -> Self {
        self.hmac = Some(hmac.into());
        self
    }

    /// Finalize into a [`BatchOp`]. Fails with [`BuilderError::MissingHmac`]
    /// when no `.hmac(tag)` was attached.
    pub fn build(self) -> Result<BatchOp, BuilderError> {
        let hmac = self.hmac.ok_or(BuilderError::MissingHmac)?;
        Ok(BatchOp::DropFunction(DropFunctionOp {
            drop_function: self.name,
            if_exists: self.if_exists,
            hmac: Some(hmac),
        }))
    }
}

impl TryIntoBatchOp for DropFunction {
    fn try_into_batch_op(self) -> Result<BatchOp, BuilderError> {
        self.build()
    }
}

/// Rename a stored function.
pub fn rename_function(from: impl Into<String>, to: impl Into<String>) -> BatchOp {
    BatchOp::RenameFunction(RenameFunctionOp {
        rename_function: from.into(),
        to: to.into(),
    })
}

/// Describe a stored function.
///
/// ```text
/// describe_function("my_fn") → { "describe_function": "my_fn" }
/// ```
pub fn describe_function(name: impl Into<String>) -> BatchOp {
    BatchOp::DescribeFunction(DescribeFunctionOp {
        describe_function: name.into(),
    })
}

/// Export a stored function's module bytes, source and hash.
///
/// ```text
/// export_function("my_fn") → { "export_function": "my_fn" }
/// ```
pub fn export_function(name: impl Into<String>) -> BatchOp {
    BatchOp::ExportFunction(ExportFunctionOp {
        export_function: name.into(),
    })
}

/// Change a stored function's optimization mode.
///
/// ```text
/// alter_function("my_fn", "never") → { "alter_function": "my_fn", "optimize": "never" }
/// ```
pub fn alter_function(name: impl Into<String>, optimize: impl Into<String>) -> BatchOp {
    BatchOp::AlterFunction(AlterFunctionOp {
        alter_function: name.into(),
        optimize: optimize.into(),
    })
}

/// Start an admission check of a module without storing it. Returns a
/// builder — exactly one of `.wasm()` / `.source()` is required.
pub fn check_function() -> CheckFunction {
    CheckFunction {
        lang: None,
        wasm: None,
        source: None,
        optimize: None,
    }
}

/// Builder for [`CheckFunctionOp`].
pub struct CheckFunction {
    lang: Option<String>,
    wasm: Option<String>,
    source: Option<String>,
    optimize: Option<String>,
}

impl CheckFunction {
    /// Override the language (`"wasm" | "shamir"`). Kept for wasm-tagged
    /// overrides/tests; `.source(lang, source)` sets `lang` itself.
    pub fn lang(mut self, lang: impl Into<String>) -> Self {
        self.lang = Some(lang.into());
        self
    }

    /// Set the pre-compiled WASM bytes (base64-encoded).
    pub fn wasm(mut self, wasm: impl Into<String>) -> Self {
        self.wasm = Some(wasm.into());
        self
    }

    /// Set the `shamir` source code to compile in-process. The first
    /// argument is the source language; only `"shamir"` is accepted (other
    /// values, e.g. `"rust"`, are refused server-side with guidance to
    /// build the module as wasm and upload it via `.wasm(...)`).
    pub fn source(mut self, lang: impl Into<String>, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self.lang = Some(lang.into());
        self
    }

    /// Set the optimization mode (`"auto" | "now" | "never"`).
    pub fn optimize(mut self, optimize: impl Into<String>) -> Self {
        self.optimize = Some(optimize.into());
        self
    }

    /// Finalize into a [`BatchOp`]. Fails with
    /// [`BuilderError::ConflictingFunctionPayload`] unless exactly one of
    /// `wasm`/`source` was set, and [`BuilderError::InvalidFunctionLang`]
    /// when `lang == "wasm"` is set without `.wasm(..)`.
    pub fn build(self) -> Result<BatchOp, BuilderError> {
        if self.lang.as_deref() == Some("wasm") && self.wasm.is_none() {
            return Err(BuilderError::InvalidFunctionLang);
        }
        if self.wasm.is_some() == self.source.is_some() {
            return Err(BuilderError::ConflictingFunctionPayload);
        }
        Ok(BatchOp::CheckFunction(CheckFunctionOp {
            check_function: CheckFunctionSpec {
                lang: self.lang,
                wasm: self.wasm,
                source: self.source,
                optimize: self.optimize,
            },
        }))
    }
}

impl TryIntoBatchOp for CheckFunction {
    fn try_into_batch_op(self) -> Result<BatchOp, BuilderError> {
        self.build()
    }
}

/// Create a function folder by path segments.
pub fn create_function_folder(segments: impl IntoIterator<Item = impl Into<String>>) -> BatchOp {
    BatchOp::CreateFunctionFolder(CreateFunctionFolderOp {
        create_function_folder: segments.into_iter().map(Into::into).collect(),
    })
}

/// Rename a function folder (and its descendant subtree) by path segments.
pub fn rename_function_folder(
    from: impl IntoIterator<Item = impl Into<String>>,
    to: impl IntoIterator<Item = impl Into<String>>,
) -> BatchOp {
    BatchOp::RenameFunctionFolder(RenameFunctionFolderOp {
        rename_function_folder: from.into_iter().map(Into::into).collect(),
        to: to.into_iter().map(Into::into).collect(),
    })
}
