//! Builders for declarative schema DDL operations and the `field()` fluent API.
//!
//! FK1 (row 11): rule `path`, `.16 compare`'s other-field path and `.17
//! foreign_key`'s parent field lower to `IdPath`s through a dictionary
//! scope at `build` time. The FK model is same-repo and flat: the parent
//! field must be exactly one segment; cross-repo FK is never enabled
//! silently. Types, formats, validators, table names are not fields and
//! keep the existing grammar.

use shamir_query_types::admin::{
    CompareDto, ConstraintsDto, FieldRuleDto, FkAction, ForeignKeyDto, NumDto,
};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::write::DVal;

use crate::dict::{self, DictError, FieldResolver};

// ── field() fluent API ─────────────────────────────────────────────────

/// Start building a [`FieldRuleDto`] for the given path segments.
///
/// ```text
/// field(["email"]).string().max_len(255).required()
/// field(["address", "zip"]).string().len(5)
/// field(["age"]).int().min(0).max(150)
/// ```
pub fn field<I, S>(path: I) -> FieldBuilder
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    FieldBuilder {
        path: path.into_iter().map(Into::into).collect(),
        ty: String::new(),
        constraints: ConstraintsDto::default(),
        compare_other: None,
        compare_op: None,
        fk: None,
    }
}

/// Fluent builder for a single [`FieldRuleDto`].
pub struct FieldBuilder {
    path: Vec<String>,
    ty: String,
    constraints: ConstraintsDto,
    /// Textual compare path (lowered at build).
    compare_other: Option<Vec<String>>,
    /// Comparison operator for `compare` (paired with `compare_other`).
    compare_op: Option<String>,
    /// Textual FK reference (table, parent field, actions) — lowered at
    /// `build(scope)`; no placeholder ID is ever stored in the builder.
    fk: Option<(String, String, FkAction, FkAction)>,
}

impl FieldBuilder {
    // ── type setters ───────────────────────────────────────────────

    /// Set the type tag to `"string"`.
    pub fn string(mut self) -> Self {
        self.ty = "string".to_owned();
        self
    }

    /// Set the type tag to `"int"`.
    pub fn int(mut self) -> Self {
        self.ty = "int".to_owned();
        self
    }

    /// Set the type tag to `"f64"`.
    pub fn f64_type(mut self) -> Self {
        self.ty = "f64".to_owned();
        self
    }

    /// Set the type tag to `"dec"`. The server refuses it in a new rule: a
    /// record holds no decimal.
    pub fn dec(mut self) -> Self {
        self.ty = "dec".to_owned();
        self
    }

    /// Set the type tag to `"bool"`.
    pub fn bool_type(mut self) -> Self {
        self.ty = "bool".to_owned();
        self
    }

    /// Set the type tag to `"bin"` (binary).
    pub fn bin(mut self) -> Self {
        self.ty = "bin".to_owned();
        self
    }

    /// Set the type tag to `"list"`.
    pub fn list(mut self) -> Self {
        self.ty = "list".to_owned();
        self
    }

    /// Set the type tag to `"map"`.
    pub fn map(mut self) -> Self {
        self.ty = "map".to_owned();
        self
    }

    /// Set the type tag to `"any"`.
    pub fn any(mut self) -> Self {
        self.ty = "any".to_owned();
        self
    }

    /// Set the type tag to `"set"`. The server refuses it in a new rule: a
    /// record holds no set.
    pub fn set(mut self) -> Self {
        self.ty = "set".to_owned();
        self
    }

    /// Set the type tag to `"null"`.
    ///
    /// Named `null_type` (not `null`) to avoid confusion with the null
    /// literal filter value.
    pub fn null_type(mut self) -> Self {
        self.ty = "null".to_owned();
        self
    }

    /// Set the type tag to an arbitrary string.
    pub fn type_tag(mut self, tag: impl Into<String>) -> Self {
        self.ty = tag.into();
        self
    }

    // ── constraint setters ─────────────────────────────────────────

    /// Mark the field as required.
    pub fn required(mut self) -> Self {
        self.constraints.required = Some(true);
        self
    }

    /// Mark the field as nullable.
    pub fn nullable(mut self) -> Self {
        self.constraints.nullable = Some(true);
        self
    }

    /// Mark the field as unsigned.
    pub fn unsigned(mut self) -> Self {
        self.constraints.unsigned = Some(true);
        self
    }

    /// Set an integer minimum bound.
    pub fn min(mut self, v: i64) -> Self {
        self.constraints.min = Some(NumDto::Int(v));
        self
    }

    /// Set a floating-point minimum bound.
    pub fn min_f64(mut self, v: f64) -> Self {
        self.constraints.min = Some(NumDto::F64(v));
        self
    }

    /// Set an integer maximum bound.
    pub fn max(mut self, v: i64) -> Self {
        self.constraints.max = Some(NumDto::Int(v));
        self
    }

    /// Set a floating-point maximum bound.
    pub fn max_f64(mut self, v: f64) -> Self {
        self.constraints.max = Some(NumDto::F64(v));
        self
    }

    /// Set an exact-length constraint.
    pub fn len(mut self, v: u64) -> Self {
        self.constraints.len = Some(v);
        self
    }

    /// Set a maximum-length constraint.
    pub fn max_len(mut self, v: u64) -> Self {
        self.constraints.max_len = Some(v);
        self
    }

    /// Set a minimum-length constraint.
    pub fn min_len(mut self, v: u64) -> Self {
        self.constraints.min_len = Some(v);
        self
    }

    /// Set the array element type constraint.
    pub fn array_of(mut self, tag: impl Into<String>) -> Self {
        self.constraints.array_of = Some(tag.into());
        self
    }

    /// Enum constraint: the field value must be one of these.
    ///
    /// Accepts an iterator of admitted literal [`DVal`]s (values, not
    /// executable maps; row 10). Use the `mpack!` macro to build scalars
    /// ergonomically. Mirrors the TS builder's `oneOf(values)`.
    pub fn one_of<I>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = DVal>,
    {
        self.constraints.one_of = Some(values.into_iter().collect());
        self
    }

    /// Set the default value stamped on INSERT for an absent field (③.2c:
    /// extended from Phase ②.4b literal-only to expression).
    ///
    /// - **Literal** `FilterValue` scalars (Null/Bool/Int/Float/String/Binary)
    ///   route through the fast `apply_defaults` path (②.4c behaviour is
    ///   unchanged).
    /// - **Expression** `FilterValue` forms route through `apply_transforms`
    ///   at admission-time. User scalars are NOT available here.
    ///
    /// Mirrors the TS builder's `.default(value)`.
    //
    // Inherent method named `default` — `FieldBuilder` does not implement
    // `Default` (clippy `should_implement_trait` would not fire), but we
    // allow it defensively for symmetry with the engine `RuleBuilder`.
    #[allow(clippy::should_implement_trait)]
    pub fn default(mut self, value: impl Into<FilterValue>) -> Self {
        self.constraints.default = Some(value.into());
        self
    }

    // ── Phase B constraint setters ─────────────────────────────────

    /// Phase B — scalar-bridge: validate the field by calling the named
    /// registered scalar as a predicate.
    pub fn scalar(mut self, name: impl Into<String>) -> Self {
        self.constraints.scalar = Some(name.into());
        self
    }

    /// Phase B — named format check (`"email"` / `"url"` / `"uuid"` / `"date"`).
    pub fn format(mut self, kind: impl Into<String>) -> Self {
        self.constraints.format = Some(kind.into());
        self
    }

    /// Phase B — cross-field comparison against another path.
    ///
    /// `op` is the comparison operator as a string (`"<"`, `"<="`, `"=="`,
    /// `"!="`, `">="`, `">"`). The textual `other` path is lowered through
    /// the dictionary scope at `build` time.
    pub fn compare<I, S>(mut self, other: I, op: impl Into<String>) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.compare_other = Some(other.into_iter().map(Into::into).collect());
        self.compare_op = Some(op.into());
        self
    }

    /// Phase C3 — unique constraint.
    pub fn unique(mut self) -> Self {
        self.constraints.unique = Some(true);
        self
    }

    /// ③.2d — server-stamping: stamp the server wall-clock nanoseconds onto
    /// this field on **every** write (INSERT and UPDATE).
    pub fn auto_now(mut self) -> Self {
        self.constraints.auto_now = true;
        self
    }

    /// ③.2d — server-stamping on INSERT only, when absent.
    pub fn auto_now_add(mut self) -> Self {
        self.constraints.auto_now_add = true;
        self
    }

    /// Phase C2 — forward-only foreign-key reference.
    ///
    /// The field value must exist in `ref_table.ref_field`. The parent field
    /// is one segment (current FK model: same-repo, flat parent field —
    /// never a child field, never cross-repo); it is lowered through the
    /// dictionary scope at `build` time.
    pub fn foreign_key(
        mut self,
        ref_table: impl Into<String>,
        ref_field: impl Into<String>,
    ) -> Self {
        self.set_fk(ref_table, ref_field, FkAction::Restrict, FkAction::NoAction);
        self
    }

    /// Phase D — foreign-key reference with an explicit `ON DELETE` action.
    pub fn foreign_key_on_delete(
        mut self,
        ref_table: impl Into<String>,
        ref_field: impl Into<String>,
        on_delete: FkAction,
    ) -> Self {
        self.set_fk(ref_table, ref_field, on_delete, FkAction::NoAction);
        self
    }

    /// Phase ②.2a — foreign-key reference with an explicit `ON UPDATE` action.
    pub fn foreign_key_on_update(
        mut self,
        ref_table: impl Into<String>,
        ref_field: impl Into<String>,
        on_update: FkAction,
    ) -> Self {
        self.set_fk(ref_table, ref_field, FkAction::Restrict, on_update);
        self
    }

    /// Phase ②.2a — foreign-key reference with both actions set explicitly.
    pub fn foreign_key_with_actions(
        mut self,
        ref_table: impl Into<String>,
        ref_field: impl Into<String>,
        on_delete: FkAction,
        on_update: FkAction,
    ) -> Self {
        self.set_fk(ref_table, ref_field, on_delete, on_update);
        self
    }

    fn set_fk(
        &mut self,
        ref_table: impl Into<String>,
        ref_field: impl Into<String>,
        on_delete: FkAction,
        on_update: FkAction,
    ) {
        self.fk = Some((ref_table.into(), ref_field.into(), on_delete, on_update));
    }

    /// Finalize into a [`FieldRuleDto`], lowering the rule path, the compare
    /// path and the FK parent field through `scope`.
    ///
    /// Refuses with [`DictError`] on an unresolved spelling — refresh
    /// (BatchOps 60/61) and retry; builders never allocate implicitly.
    pub fn build(self, scope: &dyn FieldResolver) -> Result<FieldRuleDto, DictError> {
        let mut constraints = self.constraints;
        if let (Some(other), Some(op)) = (&self.compare_other, self.compare_op) {
            constraints.compare = Some(CompareDto {
                other: dict::id_path(scope, other.clone())?,
                op,
            });
        }
        if let Some((ref_table, ref_field, on_delete, on_update)) = &self.fk {
            constraints.foreign_key = Some(ForeignKeyDto {
                ref_table: ref_table.clone(),
                ref_field: dict::single_segment(scope, ref_field.clone())?,
                on_delete: *on_delete,
                on_update: *on_update,
            });
        }
        Ok(FieldRuleDto {
            path: dict::id_path(scope, self.path)?,
            r#type: self.ty,
            constraints,
            // F-17 (#810) — client-side builder never sets this; the server
            // overwrites it unconditionally at bind time.
            keyset_safe: false,
        })
    }
}
