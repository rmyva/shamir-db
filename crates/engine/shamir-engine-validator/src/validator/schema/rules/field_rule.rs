//! A single field rule and its check logic.
//!
//! [`FieldRule`] combines a field path, a [`TypeTag`], and [`Constraints`].
//! The `FieldRule::check` method runs the type assertion and constraint
//! checks against a live `&dyn RecordFields`, accumulating errors into a
//! [`Validation`].  Phase B adds `FieldRule::check_extended` which layers
//! scalar-bridge / format / cross-field checks on top.

use std::cmp::Ordering;

use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::wire::WireFaultCode;
use shamir_types::record_view::{scalar_ref_cmp_qv, Kind, ScalarRef};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::validator::encode::Validation;
use crate::validator::record_fields::RecordFields;
use crate::validator::record_validator::ValidatorCtx;

use super::constraints::{Constraints, Num};
use super::cross_field::CrossFieldResult;
use super::format::FormatKind;
use super::one_of_set::OneOfSet;
use super::type_tag::TypeTag;

/// A single declarative field rule.
///
/// `path` identifies the field (possibly nested: `["address", "zip"]`).
/// `ty` is the expected type tag.  `constraints` holds numeric / string /
/// collection / enum checks.
#[derive(Debug, Clone)]
pub struct FieldRule {
    /// Ordered numeric field path (repository-published ids, root to leaf).
    pub path: IdPath,
    /// Expected type tag.
    pub ty: TypeTag,
    /// Additional constraints (min/max/len/unsigned/one_of/...).
    pub constraints: Constraints,
    /// Server-computed proof that this rule was bound while the table had
    /// zero rows — i.e. every row the table has ever held was validated
    /// against this rule, making the column provably homogeneous for the
    /// keyset-cursor safety gate
    /// (`order_by_column_is_schema_typed_scalar`).
    ///
    /// Defaults to `false` (unproven) for rules constructed directly
    /// (tests, rule_builder).  Set to `true` only by the DDL handlers
    /// (`handle_add_schema_rule`/`handle_set_table_schema`) when
    /// `table.count() == 0` at bind time — see
    /// `crate::admin::types::schema_ops::FieldRuleDto::keyset_safe`.
    pub keyset_safe: bool,
}

impl FieldRule {
    /// Run type + constraint checks against a present (non-absent, non-null)
    /// field value.
    ///
    /// Called from `SchemaValidator::validate` after `required` / `nullable`
    /// have already been handled.  The field is guaranteed to be present and
    /// non-null at this point.
    ///
    /// This method runs the Phase A pure checks only.  Phase B checks
    /// (scalar-bridge / format / cross-field) are layered by
    /// [`check_extended`](Self::check_extended).
    ///
    /// `one_of_set` is the precomputed membership set for this rule's
    /// `constraints.one_of` (audit group 25 / defect 2), built once by
    /// [`SchemaValidator::new`](crate::validator::schema::schema_validator::SchemaValidator::new)
    /// and threaded down from [`check_extended`](Self::check_extended).
    /// `None` falls back to the original per-call linear scan — callers
    /// that bypass `SchemaValidator` (direct `FieldRule::check` in tests)
    /// stay correct, just without the amortized-set speedup.
    ///
    /// Returns `false` on a type mismatch: no further check of the rule applies.
    ///
    /// `pub(crate)` (narrowed from `pub` alongside `check_extended` when
    /// `one_of_set: Option<&OneOfSet>` was added) — `OneOfSet` itself is
    /// `pub(crate)`, and a `pub` method may not expose a less-visible type
    /// in its signature (`private_interfaces`, denied via `-D warnings`).
    /// Production consumers use `SchemaValidator::validate` via the
    /// `RecordValidator` trait; a downstream crate's test harness that needs
    /// to call this directly (bypassing the async `validate` boundary) must
    /// go through `check_for_test` instead, which
    /// keeps `OneOfSet` out of the public surface.
    pub(crate) fn check(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        one_of_set: Option<&OneOfSet>,
        v: &mut Validation,
    ) -> bool {
        // ── Type assertion ──────────────────────────────────────────────
        if !self.type_matches(fields, path) {
            v.field_error(repo, &self.path, WireFaultCode::TypeMismatch);
            return false; // no point checking constraints on wrong type
        }

        // ── Constraints ─────────────────────────────────────────────────
        match self.ty {
            TypeTag::Int => self.check_int(fields, path, repo, v),
            TypeTag::F64 => self.check_f64(fields, path, repo, v),
            TypeTag::String => self.check_string(fields, path, repo, v),
            TypeTag::List => self.check_collection(fields, path, repo, v),
            TypeTag::Map => self.check_collection(fields, path, repo, v),
            TypeTag::Set => self.check_collection(fields, path, repo, v),
            TypeTag::Any => self.check_any(fields, path, repo, v),
            TypeTag::Dec => self.check_dec(fields, path, repo, v),
            // Bool, Bin, Null — no numeric/string constraints apply;
            // only `one_of` is relevant, checked below.
            _ => {}
        }

        // one_of applies to any type (it compares materialised values).
        self.check_one_of(fields, path, repo, one_of_set, v);
        true
    }

    /// Public test-only entry point for a downstream crate's test harness
    /// that needs to run `check` directly, bypassing the
    /// async `SchemaValidator::validate`/`RecordValidator` boundary (e.g. a
    /// sync `NativeRecordValidator` closure). Always runs the original
    /// per-call linear `one_of` scan (`one_of_set: None`) — such callers
    /// never had access to `SchemaValidator`'s precomputed `OneOfSet`
    /// (`pub(crate)`) to begin with, so this is not a behavior regression
    /// for them, only a missed amortization.
    #[cfg(any(test, feature = "test-util"))]
    pub fn check_for_test(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        v: &mut Validation,
    ) {
        let _ = self.check(fields, path, repo, None, v);
    }

    // ── Type matching ───────────────────────────────────────────────────

    /// Returns `true` if the runtime value matches the expected [`TypeTag`].
    fn type_matches(&self, fields: &dyn RecordFields, path: &[FieldId]) -> bool {
        match self.ty {
            TypeTag::Any => true,
            TypeTag::Null => {
                // Null is handled at the SchemaValidator level; if we reach
                // here, the value is present and non-null, so Null tag fails.
                false
            }
            TypeTag::String => fields.str(path).is_some(),
            TypeTag::Int => matches!(fields.scalar(path), Some(ScalarRef::Int(_))),
            TypeTag::F64 => matches!(fields.scalar(path), Some(ScalarRef::F64(_))),
            TypeTag::Bool => matches!(fields.scalar(path), Some(ScalarRef::Bool(_))),
            TypeTag::Bin => matches!(fields.scalar(path), Some(ScalarRef::Bin(_))),
            TypeTag::Dec => {
                // Dec is distinguishable only on OwnedFields (QueryValue::Dec).
                // On ViewFields (lens), Dec collapses to Bin.  We check via
                // materialize: InnerValue::Dec.
                matches!(fields.materialize(path), Some(InnerValue::Dec(_)))
            }
            TypeTag::List => {
                matches!(fields.materialize(path), Some(InnerValue::List(_)))
            }
            TypeTag::Map => {
                // On OwnedFields, `materialize(Map)` returns `InnerValue::Null`
                // because map keys need an interner for InnerValue conversion.
                // Detect Map as: Container kind + NOT List/Set via materialize.
                matches!(fields.present(path), Some(Kind::Container))
                    && !matches!(
                        fields.materialize(path),
                        Some(InnerValue::List(_) | InnerValue::Set(_))
                    )
            }
            TypeTag::Set => {
                matches!(fields.materialize(path), Some(InnerValue::Set(_)))
            }
        }
    }

    // ── Numeric checks ──────────────────────────────────────────────────

    fn check_int(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        v: &mut Validation,
    ) {
        let val = match fields.scalar(path) {
            Some(ScalarRef::Int(i)) => i,
            _ => return,
        };

        if self.constraints.unsigned && val < 0 {
            v.field_error(repo, &self.path, WireFaultCode::OutOfRange);
        }

        self.check_bounds(ScalarRef::Int(val), repo, v);
    }

    fn check_f64(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        v: &mut Validation,
    ) {
        let val = match fields.scalar(path) {
            Some(ScalarRef::F64(f)) => f,
            _ => return,
        };

        self.check_bounds(ScalarRef::F64(val), repo, v);
    }

    /// `min` / `max` hold whichever numeric kind the bound was written in.
    fn check_bounds(&self, value: ScalarRef<'_>, repo: u64, v: &mut Validation) {
        let order = |bound: &Num| {
            let bound = match bound {
                Num::Int(i) => QueryValue::Int(*i),
                Num::F64(f) => QueryValue::F64(*f),
            };
            scalar_ref_cmp_qv(value, &bound)
        };
        self.check_ordered_bounds(order, repo, v);
    }

    /// The bounds of a decimal or big integer, ordered as filters order them.
    fn check_exact_bounds(&self, value: &QueryValue, repo: u64, v: &mut Validation) {
        let order = |bound: &Num| {
            let bound = match bound {
                Num::Int(i) => ScalarRef::Int(*i),
                Num::F64(f) => ScalarRef::F64(*f),
            };
            scalar_ref_cmp_qv(bound, value).map(Ordering::reverse)
        };
        self.check_ordered_bounds(order, repo, v);
    }

    fn check_ordered_bounds(
        &self,
        order: impl Fn(&Num) -> Option<Ordering>,
        repo: u64,
        v: &mut Validation,
    ) {
        for (bound, refused) in [
            (&self.constraints.min, Ordering::Less),
            (&self.constraints.max, Ordering::Greater),
        ] {
            if bound.as_ref().and_then(&order) == Some(refused) {
                v.field_error(repo, &self.path, WireFaultCode::OutOfRange);
            }
        }
    }

    fn check_dec(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        v: &mut Validation,
    ) {
        if let Some(value) = fields.named_value(path) {
            self.check_exact_bounds(&value, repo, v);
        }
    }

    // ── String checks ───────────────────────────────────────────────────

    fn check_string(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        v: &mut Validation,
    ) {
        let s = match fields.str(path) {
            Some(s) => s,
            None => return,
        };

        let char_len = s.chars().count() as u64;

        if let Some(exact) = self.constraints.len {
            if char_len != exact {
                v.field_error(repo, &self.path, WireFaultCode::WrongLength);
            }
        }

        if let Some(max) = self.constraints.max_len {
            if char_len > max {
                v.field_error(repo, &self.path, WireFaultCode::TooLong);
            }
        }

        if let Some(min) = self.constraints.min_len {
            if char_len < min {
                v.field_error(repo, &self.path, WireFaultCode::TooShort);
            }
        }
    }

    // ── Collection checks ───────────────────────────────────────────────

    fn check_collection(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        v: &mut Validation,
    ) {
        let mat = match fields.materialize(path) {
            Some(m) => m,
            None => return,
        };

        let item_count = match &mat {
            InnerValue::List(l) => l.len() as u64,
            InnerValue::Map(m) => m.len() as u64,
            InnerValue::Set(s) => s.len() as u64,
            _ => return,
        };

        if let Some(exact) = self.constraints.len {
            if item_count != exact {
                v.field_error(repo, &self.path, WireFaultCode::WrongLength);
            }
        }

        if let Some(max) = self.constraints.max_len {
            if item_count > max {
                v.field_error(repo, &self.path, WireFaultCode::TooLong);
            }
        }

        if let Some(min) = self.constraints.min_len {
            if item_count < min {
                v.field_error(repo, &self.path, WireFaultCode::TooShort);
            }
        }

        // array_of — element type check for List only.
        if let (TypeTag::List, Some(elem_tag)) = (self.ty, self.constraints.array_of) {
            if let InnerValue::List(items) = &mat {
                self.check_array_of(items, elem_tag, repo, v);
            }
        }
    }

    /// Verify every element in a list matches `elem_tag`.
    fn check_array_of(
        &self,
        items: &[InnerValue],
        elem_tag: TypeTag,
        repo: u64,
        v: &mut Validation,
    ) {
        for item in items {
            let matches = match elem_tag {
                TypeTag::String => matches!(item, InnerValue::Str(_)),
                TypeTag::Int => matches!(item, InnerValue::Int(_)),
                TypeTag::F64 => matches!(item, InnerValue::F64(_)),
                TypeTag::Bool => matches!(item, InnerValue::Bool(_)),
                TypeTag::Bin => matches!(item, InnerValue::Bin(_)),
                TypeTag::Dec => matches!(item, InnerValue::Dec(_)),
                TypeTag::Null => matches!(item, InnerValue::Null),
                TypeTag::List => matches!(item, InnerValue::List(_)),
                TypeTag::Map => matches!(item, InnerValue::Map(_)),
                TypeTag::Set => matches!(item, InnerValue::Set(_)),
                TypeTag::Any => true,
            };
            if !matches {
                v.field_error(repo, &self.path, WireFaultCode::TypeMismatch);
                return; // one error per rule, not per element
            }
        }
    }

    // ── one_of ──────────────────────────────────────────────────────────

    fn check_one_of(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        one_of_set: Option<&OneOfSet>,
        v: &mut Validation,
    ) {
        if let Some(set) = one_of_set {
            // Fast path (audit group 25 / defect 2): O(1) hash-set probe
            // with a BORROWED scalar — no `materialize_as_qv` allocation.
            if let Some(sr) = fields.scalar(path) {
                if !set.contains_scalar(sr) {
                    v.field_error(repo, &self.path, WireFaultCode::NotInEnum);
                }
                return;
            }
            if let Some(value) = fields.borrowed_value(path) {
                if !set.contains_materialized(value) {
                    v.field_error(repo, &self.path, WireFaultCode::NotInEnum);
                }
                return;
            }
            // Non-scalar values without a compatible borrowed representation.
            match fields.named_value(path) {
                Some(value) => {
                    if !set.contains_materialized(&value) {
                        v.field_error(repo, &self.path, WireFaultCode::NotInEnum);
                    }
                }
                None => {
                    v.field_error(repo, &self.path, WireFaultCode::NotInEnum);
                }
            }
            return;
        }

        // Fallback: no precomputed set supplied (a caller that bypasses
        // `SchemaValidator`, e.g. a direct `FieldRule::check` unit test) —
        // original linear scan over the raw `Vec<QueryValue>`.
        let allowed = match &self.constraints.one_of {
            Some(vals) if !vals.is_empty() => vals,
            _ => return,
        };

        if let Some(sr) = fields.scalar(path) {
            let matches = allowed.iter().any(|value| match (sr, value) {
                (ScalarRef::Null, QueryValue::Null) => true,
                (ScalarRef::Bool(a), QueryValue::Bool(b)) => a == *b,
                (ScalarRef::Int(a), QueryValue::Int(b)) => a == *b,
                (ScalarRef::F64(a), QueryValue::F64(b)) => a == *b || (a.is_nan() && b.is_nan()),
                (ScalarRef::Str(a), QueryValue::Str(b)) => a == b.as_str(),
                (ScalarRef::Bin(a), QueryValue::Bin(b)) => a == b.as_slice(),
                _ => false,
            });
            if !matches {
                v.field_error(repo, &self.path, WireFaultCode::NotInEnum);
            }
            return;
        }
        if let Some(actual) = fields.borrowed_value(path) {
            if !allowed.contains(actual) {
                v.field_error(repo, &self.path, WireFaultCode::NotInEnum);
            }
            return;
        }

        // Materialise the value and convert to QueryValue for comparison.
        let actual = self.materialize_as_qv(fields, path);
        let actual = match actual {
            Some(qv) => qv,
            None => {
                v.field_error(repo, &self.path, WireFaultCode::NotInEnum);
                return;
            }
        };

        if !allowed.contains(&actual) {
            v.field_error(repo, &self.path, WireFaultCode::NotInEnum);
        }
    }

    /// Materialise the field value as a [`QueryValue`] for `one_of` / FK comparison.
    pub fn materialize_as_qv(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
    ) -> Option<QueryValue> {
        // Try scalar first (cheap, borrow-based).
        if let Some(sr) = fields.scalar(path) {
            return Some(scalar_ref_to_qv(sr));
        }
        // Containers / Dec, map keys spelled.
        fields.named_value(path)
    }

    // ── Any-typed constraints ───────────────────────────────────────────

    /// For `TypeTag::Any`, we still check numeric/string/collection
    /// constraints if the runtime value happens to be of the matching kind.
    fn check_any(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        v: &mut Validation,
    ) {
        // Try numeric checks if the value is Int or F64.
        match fields.scalar(path) {
            Some(ScalarRef::Int(_)) => self.check_int(fields, path, repo, v),
            Some(ScalarRef::F64(_)) => self.check_f64(fields, path, repo, v),
            Some(ScalarRef::Str(_)) => self.check_string(fields, path, repo, v),
            _ => {}
        }
        // Collection checks if materialised as a container. A big integer or a
        // decimal is no borrowed scalar.
        match fields.materialize(path) {
            Some(InnerValue::List(_) | InnerValue::Map(_) | InnerValue::Set(_)) => {
                self.check_collection(fields, path, repo, v);
            }
            Some(InnerValue::Big(_) | InnerValue::Dec(_)) => {
                let Some(value) = fields.named_value(path) else {
                    return;
                };
                if self.constraints.unsigned
                    && scalar_ref_cmp_qv(ScalarRef::Int(0), &value) == Some(Ordering::Greater)
                {
                    v.field_error(repo, &self.path, WireFaultCode::OutOfRange);
                }
                self.check_exact_bounds(&value, repo, v);
            }
            _ => {}
        }
    }

    // ── Phase B: scalar-bridge / format / cross-field ──────────────────

    /// Run Phase A pure checks ([`check`](Self::check)) **plus** the Phase B
    /// checks: scalar-bridge, format, and cross-field comparison.
    ///
    /// `ctx` carries the optional `ScalarResolver` — when `None`,
    /// scalar-bridge rules are silently skipped (they do not panic).  Format
    /// and cross-field checks are pure and always run when configured.
    ///
    /// `pub(crate)` — see [`check`](Self::check)'s doc for why.
    pub(crate) fn check_extended(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        ctx: Option<&ValidatorCtx<'_>>,
        one_of_set: Option<&OneOfSet>,
        v: &mut Validation,
    ) {
        // Phase A pure checks. A wrong type is one fault, not one per check.
        if !self.check(fields, path, repo, one_of_set, v) {
            return;
        }

        // Phase B — format (pure, no ctx needed).
        if let Some(fmt) = self.constraints.format {
            self.check_format(fields, path, repo, fmt, v);
        }

        // Phase B — scalar-bridge (needs the resolver; skipped silently if
        // the ctx carries no resolver).
        if let Some(name) = &self.constraints.scalar {
            let resolver = ctx.and_then(|c| c.scalars());
            match resolver {
                Some(r) => self.check_scalar_bridge(fields, path, repo, name, r, v),
                None => {
                    // No resolver wired — scalar-bridge rule is silently
                    // skipped.  This is the documented behaviour for paths
                    // where `ValidatorCtx::scalars() == None`.
                }
            }
        }

        // Phase B — cross-field (pure, no ctx needed).
        if let Some(cmp) = &self.constraints.compare {
            self.check_cross_field(fields, path, repo, cmp, v);
        }
    }

    /// Format check — apply [`FormatKind::matches`] to the string value.
    fn check_format(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        fmt: FormatKind,
        v: &mut Validation,
    ) {
        let s = match fields.str(path) {
            Some(s) => s,
            None => {
                // Non-string value where a format is required.
                v.field_error(repo, &self.path, WireFaultCode::BadFormat);
                return;
            }
        };
        if !fmt.matches(s) {
            v.field_error(repo, &self.path, WireFaultCode::BadFormat);
        }
    }

    /// Scalar-bridge — call the named scalar as a predicate over the field.
    ///
    /// The scalar receives the materialised field value as its single
    /// argument and must return `Bool`.  Anything else (unknown function,
    /// arity error, non-bool return) is recorded as a `scalar_check_failed`
    /// error — failing closed is safer than silently accepting.
    fn check_scalar_bridge(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        name: &str,
        resolver: &shamir_funclib::scalar_resolver::ScalarResolver,
        v: &mut Validation,
    ) {
        let arg = match self.materialize_as_qv(fields, path) {
            Some(qv) => qv,
            None => {
                v.field_error(repo, &self.path, WireFaultCode::Validation);
                return;
            }
        };
        match resolver.call_offloaded(name, &[arg]) {
            Ok(QueryValue::Bool(true)) => {
                // Predicate passed.
            }
            Ok(QueryValue::Bool(false)) => {
                v.field_error(repo, &self.path, WireFaultCode::Validation);
            }
            Ok(_) => {
                // Non-bool return — the scalar is not a valid predicate.
                v.field_error(repo, &self.path, WireFaultCode::Validation);
            }
            Err(_) => {
                // Unknown function / arity / type error — fail closed.
                v.field_error(repo, &self.path, WireFaultCode::Validation);
            }
        }
    }

    /// Cross-field comparison.
    fn check_cross_field(
        &self,
        fields: &dyn RecordFields,
        path: &[FieldId],
        repo: u64,
        cmp: &super::cross_field::CrossFieldCompare,
        v: &mut Validation,
    ) {
        // `compare` on a container field is refused now; a stored one stays
        // without effect, as before.
        if matches!(self.ty, TypeTag::List | TypeTag::Map | TypeTag::Set) {
            return;
        }
        match cmp.check(fields, path) {
            CrossFieldResult::Ok => {}
            CrossFieldResult::Violated => {
                v.field_error(repo, &self.path, WireFaultCode::CompareViolation);
            }
            CrossFieldResult::TypeMismatch => {
                v.field_error(repo, &self.path, WireFaultCode::CompareViolation);
            }
            CrossFieldResult::Skipped => {
                // Either path absent — silently skip (a `required` rule on
                // that field is the right way to catch absence).
            }
        }
    }
}

// ── helpers ─────────────────────────────────────────────────────────────────

fn scalar_ref_to_qv(sr: ScalarRef<'_>) -> QueryValue {
    match sr {
        ScalarRef::Null => QueryValue::Null,
        ScalarRef::Bool(b) => QueryValue::Bool(b),
        ScalarRef::Int(i) => QueryValue::Int(i),
        ScalarRef::F64(f) => QueryValue::F64(f),
        ScalarRef::Str(s) => QueryValue::Str(s.to_owned()),
        ScalarRef::Bin(b) => QueryValue::Bin(b.to_vec()),
    }
}
