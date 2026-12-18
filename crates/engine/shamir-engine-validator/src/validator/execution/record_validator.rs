//! The narrow `RecordValidator` role — a validator is NOT a general-purpose
//! `ShamirFunction`.
//!
//! `RecordValidator` receives field access by name via `&dyn RecordFields`
//! and a lean [`ValidatorCtx`]; it returns a [`Validation`].  Interning is
//! hidden from the validator author.

use std::sync::Arc;

use async_trait::async_trait;
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_types::access::Actor;
use shamir_types::core::interner::{Interner, InternerKey};

use crate::validator::{
    record_fields::RecordFields, validator_db_probe::ValidatorDbProbe, Validation,
};

// ── ValidatorCtx ──────────────────────────────────────────────────────────────

/// Narrow context passed to every [`RecordValidator::validate`] call.
///
/// - `actor` — the identity that initiated the write.
/// - [`field_name`](Self::field_name) — the ONLY interner capability exposed:
///   de-intern a field id back to its name for an error message. The interner
///   itself is held privately so declarative / user validators cannot iterate
///   keys, intern new names, or otherwise reach the full [`Interner`] surface.
/// - [`scalars`](Self::scalars) — optional [`ScalarResolver`] for Phase B
///   scalar-bridge rules.  When `None`, scalar-bridge rules are silently
///   skipped (the validator does not panic).
/// - [`db`](Self::db) — optional tx-scoped read-only [`ValidatorDbProbe`] for Phase C
///   relational checks (`foreign_key` C2, `unique` C3).  When `None`, relational
///   rules are silently skipped (same fail-open precedent as `scalars`).
///   Attached on the write path via [`with_db`](Self::with_db).
pub struct ValidatorCtx<'a> {
    /// Who initiated the write.
    pub actor: &'a Actor,
    /// Repo scope slot (§B/§15): every field-scoped fault this validator
    /// emits is published under this slot.
    pub repo: u64,
    /// Repo interner — **private**. Reached only through
    /// [`field_name`](Self::field_name); never exposed wholesale to validators.
    interner: &'a Interner,
    /// Optional scalar resolver (Phase B scalar-bridge).  `None` on paths
    /// where no resolver is wired (e.g. tests, or tables without a user
    /// scalar layer) — scalar-bridge rules silently skip in that case.
    scalars: Option<&'a ScalarResolver>,
    /// Optional tx-scoped read-only DB handle (Phase C1).  `None` on paths
    /// where no transaction context is wired (unit tests, non-relational
    /// validators) — relational rules silently skip (fail-open).
    db: Option<&'a dyn ValidatorDbProbe>,
}

impl<'a> ValidatorCtx<'a> {
    /// Construct a validator context from the actor, the repo scope slot and
    /// the repo interner, with **no** scalar resolver (scalar-bridge rules
    /// will be skipped).
    pub fn new(actor: &'a Actor, repo: u64, interner: &'a Interner) -> Self {
        Self {
            actor,
            repo,
            interner,
            scalars: None,
            db: None,
        }
    }

    /// Construct a validator context with a scalar resolver attached.
    ///
    /// This is the Phase B entry point: scalar-bridge rules in a
    /// [`SchemaValidator`](crate::validator::schema::SchemaValidator) resolve their
    /// named scalar through this resolver.
    pub fn with_scalars(
        actor: &'a Actor,
        repo: u64,
        interner: &'a Interner,
        scalars: &'a ScalarResolver,
    ) -> Self {
        Self {
            actor,
            repo,
            interner,
            scalars: Some(scalars),
            db: None,
        }
    }

    /// Construct a validator context with a scalar resolver AND a tx-scoped
    /// read-only [`ValidatorDbProbe`] attached.
    ///
    /// This is the Phase C1 write-path entry point: the write executor builds
    /// a `ValidatorDb` from the active `TxContext` + `TableManager` (+
    /// optional `TableResolver`) and attaches it here so relational validators
    /// (`foreign_key` C2, `unique` C3) can read database state on the tx's
    /// snapshot without re-entering the write/commit pipeline.
    pub fn with_db(
        actor: &'a Actor,
        repo: u64,
        interner: &'a Interner,
        scalars: &'a ScalarResolver,
        db: &'a dyn ValidatorDbProbe,
    ) -> Self {
        Self {
            actor,
            repo,
            interner,
            scalars: Some(scalars),
            db: Some(db),
        }
    }

    /// Resolve one field-name spelling to its published [`FieldId`] through
    /// the repo interner.
    ///
    /// This is a local adapter capability for the unchanged guest ABI (§13):
    /// guest answers still name fields, and only names that resolve in this
    /// repo become typed faults. It cannot iterate keys, intern new names,
    /// or otherwise touch the full [`Interner`] surface.
    pub fn resolve_field(&self, name: &str) -> Option<FieldId> {
        let key: InternerKey = self.interner.get_ind(name)?;
        FieldId::new(key.id())
    }

    /// De-intern a field id back to its name, for the local WASM-ABI
    /// adapters that must spell a typed path into the guest's named form.
    /// This is the only interner capability a validator gets beyond
    /// [`resolve_field`](Self::resolve_field).
    pub fn field_name(&self, id: FieldId) -> Option<Arc<str>> {
        self.interner.get_str(&InternerKey::new(id.get()))
    }

    /// The scalar resolver, if one was attached via [`with_scalars`](Self::with_scalars).
    ///
    /// Returns `None` on paths where no resolver is wired; scalar-bridge
    /// rules must treat `None` as "skip silently" (never panic).
    pub fn scalars(&self) -> Option<&ScalarResolver> {
        self.scalars
    }

    /// The tx-scoped read-only DB handle, if one was attached via
    /// [`with_db`](Self::with_db).
    ///
    /// Returns `None` on paths where no transaction context is wired
    /// (unit tests, non-relational validators); relational rules
    /// (`foreign_key`, `unique`) must treat `None` as "skip silently"
    /// (never panic) — matching the Phase B scalar-bridge fail-open precedent.
    pub fn db(&self) -> Option<&dyn ValidatorDbProbe> {
        self.db
    }
}

// ── RecordValidator trait ─────────────────────────────────────────────────────

/// A validator in the narrow role: `(new_record, old_record, ctx) → Validation`.
///
/// Implementors must be `Send + Sync` (validators live in an `Arc` in the
/// registry and are called concurrently from multiple write paths).
///
/// The method is `async` to support WASM validators (which require an async
/// guest call).  Native validators simply return immediately.
///
/// # Implementing
///
/// Use [`crate::validator::NativeRecordValidator`] for Rust closures and
/// [`crate::validator::WasmRecordValidator`] for WASM guests.  Declarative
/// `SchemaValidator` will implement this trait in Phase A.
#[async_trait]
pub trait RecordValidator: Send + Sync {
    /// Validate a write operation.
    ///
    /// - `new` — the record being written (always `Some` for
    ///   INSERT/UPDATE/UPSERT; `None` for DELETE where only `old` is set).
    /// - `old` — the previous record (for UPDATE/UPSERT/DELETE; `None` for
    ///   pure INSERT).
    /// - `ctx` — actor + interner for error construction.
    async fn validate(
        &self,
        new: Option<&dyn RecordFields>,
        old: Option<&dyn RecordFields>,
        ctx: &ValidatorCtx<'_>,
    ) -> Validation;

    /// Return all foreign-key references declared by this validator.
    ///
    /// Each entry is `(field_path, fk_ref)`. The default implementation
    /// returns an empty vec — only `SchemaValidator` overrides this to
    /// expose its declarative FK rules (Phase D reverse-FK discovery).
    fn fk_refs(&self) -> Vec<(IdPath, crate::validator::schema::ForeignKeyRef)> {
        Vec::new()
    }

    /// Whether the validator declares `field` as nullable.
    ///
    /// Returns `None` if this validator has no rule for `field`; the caller
    /// continues searching other validators.  Only `SchemaValidator`
    /// overrides this (Phase D.2 — SET NULL nullable enforcement).  The
    /// default returns `None` (no opinion → caller fails closed).
    fn nullable_for_field(&self, _field: FieldId) -> Option<bool> {
        None
    }

    /// Return all literal-default rules declared by this validator.
    ///
    /// Each entry is `(field_path, default_value)` for every rule whose
    /// `constraints.default = Some(...)`.  Only `SchemaValidator` overrides
    /// this (Phase ②.4c — the pre-encode INSERT stamp uses the aggregated
    /// list to fill absent fields before validation + storage).  The default
    /// returns an empty vec — native/WASM validators carry no defaults.
    fn defaults(&self) -> Vec<(IdPath, shamir_types::types::value::QueryValue)> {
        Vec::new()
    }

    /// Return all declarative transform rules declared by this validator.
    ///
    /// Each entry is `(field_path, transform_spec)`.  Only
    /// `SchemaValidator` overrides this (③.2b framework — the pre-encode
    /// INSERT pass applies computed-defaults and server-side timestamps).
    /// The default returns an empty vec — native/WASM validators carry no
    /// transforms.  Zеркало `defaults()`.
    fn transforms(&self) -> Vec<(IdPath, crate::validator::TransformSpec)> {
        Vec::new()
    }

    /// Downcast hook for callers that need read-only schema-rule
    /// introspection without the `RecordValidator` trait becoming a general
    /// `dyn Any` grab-bag.
    ///
    /// Used by the keyset-cursor schema-safety gate (F-1, #792,
    /// `crates/server/shamir-server/src/db_handler/cursor_handlers.rs`'s
    /// `order_by_column_is_schema_typed_scalar`) to ask "is this bound
    /// validator a [`SchemaValidator`](crate::validator::schema::SchemaValidator), and
    /// if so what are its rules?" — a schema-enforced, fixed, non-container
    /// scalar type on the ORDER BY column proves the column is homogeneous
    /// by construction, closing the "mixed `QueryValue` type in one column"
    /// keyset gap for schema-typed tables.
    ///
    /// Default `None`; only [`SchemaValidator`](crate::validator::schema::SchemaValidator)
    /// overrides it.
    fn as_schema_rules(&self) -> Option<&[crate::validator::schema::FieldRule]> {
        None
    }
}
