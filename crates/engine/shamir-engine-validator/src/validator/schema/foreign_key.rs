//! Foreign-key reference descriptor (Phase C2).
//!
//! [`ForeignKeyRef`] identifies the parent table and field that the child
//! field must reference.  The existence check is performed at write time by
//! [`SchemaValidator`](super::schema_validator::SchemaValidator) via
//! [`ValidatorDbProbe::exists_in`](crate::validator::validator_db_probe::ValidatorDbProbe::exists_in).
//!
//! Phase D adds [`on_delete`](ForeignKeyRef::on_delete) — the referential
//! action applied when the parent row is deleted.
//!
//! Phase ②.2a adds [`on_update`](ForeignKeyRef::on_update) — the surface
//! mirror of `on_delete` (wire + DTO + builders). No enforcement yet; that
//! lands in ②.2b.

use shamir_query_types::admin::FkAction;
use shamir_query_types::read::FieldId;

/// A forward-only foreign-key reference.
///
/// The parent table keeps its string name (§11: table names are not fields);
/// the parent field is a repository-published [`FieldId`]. Per §11 the FK
/// model is same-repo with a flat parent field — one segment, no cross-repo
/// reference and no child-field indexing.
#[derive(Debug, Clone, PartialEq)]
pub struct ForeignKeyRef {
    /// The parent table name (flat, same repo).
    pub ref_table: String,
    /// The field id in the parent table that must contain the referenced value.
    pub ref_field: FieldId,
    /// Referential action on parent delete (Phase D).
    ///
    /// Default is [`FkAction::NoAction`] — legacy schemas constructed via
    /// `ForeignKeyRef::new` (which pre-dates Phase D) get `NoAction` so
    /// existing delete behavior is unchanged.
    pub on_delete: FkAction,
    /// Referential action on parent update (Phase ②.2a — surface only).
    ///
    /// Default is [`FkAction::NoAction`]; mirrors `on_delete` for backward
    /// compat (legacy schemas without `on_update` deserialize to `NoAction`).
    pub on_update: FkAction,
}

impl ForeignKeyRef {
    /// Construct a new foreign-key reference with both actions set to
    /// `NoAction`.
    ///
    /// This preserves backward compatibility for callers that pre-date
    /// Phase D / ②.2a. Use [`with_on_delete`](Self::with_on_delete) /
    /// [`with_on_update`](Self::with_on_update) /
    /// [`with_actions`](Self::with_actions) to specify non-default actions.
    pub fn new(ref_table: impl Into<String>, ref_field: FieldId) -> Self {
        Self {
            ref_table: ref_table.into(),
            ref_field,
            on_delete: FkAction::NoAction,
            on_update: FkAction::NoAction,
        }
    }

    /// Construct a foreign-key reference with an explicit `on_delete` action
    /// and `on_update = NoAction`.
    pub fn with_on_delete(
        ref_table: impl Into<String>,
        ref_field: FieldId,
        on_delete: FkAction,
    ) -> Self {
        Self {
            ref_table: ref_table.into(),
            ref_field,
            on_delete,
            on_update: FkAction::NoAction,
        }
    }

    /// Construct a foreign-key reference with an explicit `on_update` action
    /// and `on_delete = NoAction`.
    ///
    /// Phase ②.2a — surface mirror of [`with_on_delete`](Self::with_on_delete).
    pub fn with_on_update(
        ref_table: impl Into<String>,
        ref_field: FieldId,
        on_update: FkAction,
    ) -> Self {
        Self {
            ref_table: ref_table.into(),
            ref_field,
            on_delete: FkAction::NoAction,
            on_update,
        }
    }

    /// Construct a foreign-key reference with both actions set explicitly.
    ///
    /// Phase ②.2a — combined constructor for FKs that need both `on_delete`
    /// and `on_update` actions.
    pub fn with_actions(
        ref_table: impl Into<String>,
        ref_field: FieldId,
        on_delete: FkAction,
        on_update: FkAction,
    ) -> Self {
        Self {
            ref_table: ref_table.into(),
            ref_field,
            on_delete,
            on_update,
        }
    }
}
