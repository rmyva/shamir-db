//! [`SchemaValidator`] — declarative `impl RecordValidator`.
//!
//! Compiles a set of [`FieldRule`]s into a validator that checks every rule
//! against the incoming record via `&dyn RecordFields`.  Pure checks (Phase A/B)
//! plus async DB-read FK checks (Phase C2).

use async_trait::async_trait;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::IdPath;
use shamir_query_types::wire::WireFaultCode;
use smallvec::SmallVec;

use crate::validator::encode::Validation;
use crate::validator::record_fields::RecordFields;
use crate::validator::record_validator::{RecordValidator, ValidatorCtx};
use shamir_query_types::TableRef;

use shamir_types::types::value::QueryValue;

use super::field_rule::FieldRule;
use super::one_of_set::OneOfSet;

/// Declarative schema validator.
///
/// Holds a compiled rule-set and implements [`RecordValidator`].  The
/// validator is pure: it reads fields via `RecordFields` and never touches
/// the database.  Registration and auto-binding are handled by a higher
/// layer (Phase A2).
#[derive(Debug, Clone)]
pub struct SchemaValidator {
    /// Compiled field rules.
    pub rules: Vec<FieldRule>,
    /// Precomputed `one_of` membership sets, index-aligned with `rules`
    /// (`one_of_sets[i]` corresponds to `rules[i]`) — built once here instead
    /// of re-scanning the raw `Vec<QueryValue>` per record (audit group 25 /
    /// defect 2). `None` at an index means that rule has no (or an empty)
    /// `one_of` constraint.
    one_of_sets: Vec<Option<OneOfSet>>,
}

impl SchemaValidator {
    /// Create a new schema validator from a list of field rules.
    pub fn new(rules: Vec<FieldRule>) -> Self {
        let one_of_sets = rules
            .iter()
            .map(|r| OneOfSet::build(r.constraints.one_of.as_deref()))
            .collect();
        Self { rules, one_of_sets }
    }

    /// Collect all foreign-key references declared in the rules.
    ///
    /// Returns `(field_path, fk_ref)` for every rule that has a
    /// `constraints.foreign_key` set. Used by Phase D reverse-FK
    /// discovery (the RESTRICT gate).
    pub fn collect_fk_refs(&self) -> Vec<(IdPath, super::ForeignKeyRef)> {
        self.rules
            .iter()
            .filter_map(|r| {
                r.constraints
                    .foreign_key
                    .as_ref()
                    .map(|fk| (r.path.clone(), fk.clone()))
            })
            .collect()
    }

    /// Collect all **literal**-default rules declared in this validator.
    ///
    /// Returns `(field_path, default_value)` for every rule whose
    /// `constraints.default = Some(literal)` where `literal` is a
    /// [`FilterValue`] scalar (Null/Bool/Int/Float/String/Binary/Array).
    /// Expression forms (`$fn` / `$ref` / `$expr` / `$cond` / `$param` /
    /// `$query`) are routed through `transforms()` → `apply_transforms` as
    /// `ComputedDefault(expr)` instead.
    ///
    /// Used by the ②.4c INSERT stamp: the write path calls this once per
    /// batch and fills each ABSENT field with its default BEFORE encode +
    /// validation, so the stamped value is what gets stored AND validated.
    /// Present fields (including explicit `Null`) are never touched —
    /// replay-safe by construction (see DDL-EVOLUTION-PLAN §②.4a variant B).
    pub fn collect_defaults(&self) -> Vec<(IdPath, QueryValue)> {
        self.rules
            .iter()
            .filter_map(|r| {
                let fv = r.constraints.default.as_ref()?;
                if is_literal_filter_value(fv) {
                    filter_value_to_query_value(fv).map(|qv| (r.path.clone(), qv))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Collect computed-default transform rules declared in this validator.
    ///
    /// Returns `(field_path, ComputedDefault(expr))` for every rule whose
    /// `constraints.default = Some(expr)` where `expr` is an expression
    /// `FilterValue` (`$fn` / `$ref` / `$expr` / `$cond` / etc.).
    ///
    /// Literal defaults are routed through `collect_defaults()` → fast path.
    /// Expression defaults land here → `apply_transforms` evaluates them
    /// through `builtin_scalars()` at admission-time (same boundary as
    /// inline `$fn` fields in `resolve_computed_record`).  User-registered
    /// scalars are NOT available in computed-defaults (future work).
    pub fn collect_computed_defaults(&self) -> Vec<(IdPath, crate::validator::TransformSpec)> {
        self.rules
            .iter()
            .filter_map(|r| {
                let fv = r.constraints.default.as_ref()?;
                if !is_literal_filter_value(fv) {
                    Some((
                        r.path.clone(),
                        crate::validator::TransformSpec::ComputedDefault(fv.clone()),
                    ))
                } else {
                    None
                }
            })
            .collect()
    }
}

#[async_trait]
impl RecordValidator for SchemaValidator {
    async fn validate(
        &self,
        new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        // If there is no new record (DELETE), the schema validator accepts
        // unconditionally — field constraints apply only to writes that
        // produce a new record.
        let fields = match new {
            Some(f) => f,
            None => return Validation::accept(),
        };

        let mut v = Validation::accept();
        let repo = ctx.repo;

        for (idx, rule) in self.rules.iter().enumerate() {
            // SmallVec avoids the heap allocation paid on every rule/record
            // for the common short-path case (audit group 25 / defect 3);
            // 4 inline segments covers the overwhelming majority of field
            // paths without spilling.
            let path_refs: SmallVec<[shamir_query_types::read::FieldId; 4]> =
                SmallVec::from_slice(rule.path.segments());
            let one_of_set = self.one_of_sets[idx].as_ref();

            match fields.present(&path_refs) {
                // Field absent.
                None if rule.constraints.required => {
                    v.field_error(repo, &rule.path, WireFaultCode::MissingRequired);
                }
                None => {
                    // Absent and not required — skip.
                }
                // Field present as Null.
                Some(shamir_types::record_view::Kind::Null) if rule.constraints.nullable => {
                    // Null is allowed — FK on NULL is skipped (standard SQL
                    // semantics: a NULL foreign key is always valid).
                }
                Some(shamir_types::record_view::Kind::Null) => {
                    v.field_error(repo, &rule.path, WireFaultCode::NullNotAllowed);
                }
                // Field present with a value — run type + constraint checks.
                Some(_) => {
                    rule.check_extended(fields, &path_refs, repo, Some(ctx), one_of_set, &mut v);

                    // Phase C2 — foreign_key existence check (async DB read).
                    // Runs whenever ctx.db() is Some AND a cross-table resolver
                    // is wired. In production the server wraps every batch in a
                    // tx context with the resolver, so FK fires on BOTH
                    // transactional and autocommit writes (see the
                    // `autocommit also enforces FK` e2e). It is skipped only on
                    // the raw-engine implicit path that passes resolver = None
                    // (query_runner autocommit arm / unit fixtures) — there
                    // db.exists_in returns Ok(false) → fail-open skip.
                    if let Some(fk) = &rule.constraints.foreign_key {
                        if let Some(db) = ctx.db() {
                            // Materialise the field value as QueryValue for the
                            // FK lookup.
                            if let Some(field_qv) = rule.materialize_as_qv(fields, &path_refs) {
                                // The parent lives in the written table's
                                // repository, not in the default one.
                                let table_ref = match db.repo_name() {
                                    Some(repo) => TableRef::with_repo(repo, &fk.ref_table),
                                    None => TableRef::new(&fk.ref_table),
                                };
                                match db.exists_in(&table_ref, fk.ref_field, &field_qv).await {
                                    Ok(true) => {
                                        // Referenced value exists — FK satisfied.
                                    }
                                    Ok(false) => {
                                        v.field_error(repo, &rule.path, WireFaultCode::FkViolation);
                                    }
                                    Err(e) => {
                                        // DB read error — fail closed.
                                        log::warn!(
                                            "SchemaValidator FK check error on field {:?}: {}",
                                            rule.path,
                                            e
                                        );
                                        v.field_error(repo, &rule.path, WireFaultCode::FkViolation);
                                    }
                                }
                            }
                        }
                        // else: ctx.db() == None → FK check skipped. This is
                        // the raw-engine path with no tx threaded (legacy/unit
                        // callers). Through the server, ctx.db() is always Some
                        // and FK is enforced; only the resolver=None implicit
                        // arm fails open (see foreign_key doc on Constraints).
                    }

                    // Phase C3 — unique constraint (async DB read).
                    //
                    // ┌─────────────────────────────────────────────────────────┐
                    // │ DEFENSE-IN-DEPTH: two-layer unique contract (②.3b)     │
                    // ├─────────────────────────────────────────────────────────┤
                    // │ This block is the LOGICAL layer — a fail-fast probe     │
                    // │ producing a clean field-scoped `unique_violation`. It  │
                    // │ is NOT the authority on physical atomicity; that role  │
                    // │ belongs to the index-guard layer (HIGH-A):             │
                    // │                                                       │
                    // │   • `unique_write_lock` (table_manager.rs:426)         │
                    // │     — `tokio::sync::Mutex` serialising the non-tx      │
                    // │     validate-then-write-then-index window AND the tx   │
                    // │     commit re-check + posting (closes the non-tx ↔     │
                    // │     tx-commit race).                                  │
                    // │   • within-batch dedup — `commit_tx_inner` Phase 2.6   │
                    // │     scans the staged write set before postings apply.  │
                    // │                                                       │
                    // │ The DDL-invariant `validate_unique_indexes`            │
                    // │ (admin_schema.rs:103) — `unique` schema-rule ⟹ single │
                    // │-field unique index — GUARANTEES the probe is O(1): it  │
                    // │ resolves the field's index and delegates to            │
                    // │ `ValidatorDb::exists_in_self` → `lookup_by_index`      │
                    // │ (validator_db.rs:299), with a scan fallback only when  │
                    // │ the value type has no inner scalar form.              │
                    // │                                                       │
                    // │ The probe fires on BOTH transactional and autocommit   │
                    // │ writes: the autocommit path routes through             │
                    // │ `run_implicit_batch_tx`, so `ctx.db()` is `Some` here  │
                    // │ (unlike the FK check, which additionally requires a   │
                    // │ cross-table resolver — see the FK block above). The    │
                    // │ probe is skipped ONLY when no tx is threaded at all    │
                    // │ (raw-engine / unit callers); in that arm the index-    │
                    // │ guard alone still enforces uniqueness physically.      │
                    // │                                                       │
                    // │ Because the probe runs pre-commit it has a TOCTOU      │
                    // │ window — it is early diagnosis, not the serialiser.    │
                    // │ Treat the two layers as complementary, not redundant.  │
                    // └─────────────────────────────────────────────────────────┘
                    //
                    // NULL-bypass: `materialize_as_qv` returns `None` for a
                    // missing/NULL field, so a unique field whose value is NULL
                    // skips the probe entirely (SQL semantics — unique does not
                    // constrain NULL). The index-guard layer does the same.
                    //
                    // UPDATE-skip-if-unchanged: on UPDATE, if the new value
                    // equals the old (committed) value for this field, the
                    // probe is skipped — the record already owns that value.
                    if rule.constraints.unique {
                        if let Some(db) = ctx.db() {
                            if let Some(field_qv) = rule.materialize_as_qv(fields, &path_refs) {
                                // On UPDATE: if the unique field's value has not
                                // changed, skip the check — the record already
                                // owns that value in committed state.
                                let old_value = _old.and_then(|old_fields| {
                                    rule.materialize_as_qv(old_fields, &path_refs)
                                });
                                let skip = old_value
                                    .as_ref()
                                    .map(|ov| ov == &field_qv)
                                    .unwrap_or(false);

                                if !skip {
                                    let field_id = rule.path.segments()[0];
                                    // exclude_rid: None for INSERT (no old record);
                                    // for UPDATE the old_value != new_value case means
                                    // the committed record still holds the old value,
                                    // so exists_in_self for the NEW value won't
                                    // self-match.
                                    match db.exists_in_self(field_id, &field_qv, None).await {
                                        Ok(true) => {
                                            v.field_error(
                                                repo,
                                                &rule.path,
                                                WireFaultCode::UniqueViolation,
                                            );
                                        }
                                        Ok(false) => {
                                            // No duplicate — unique satisfied.
                                        }
                                        Err(e) => {
                                            // DB read error — fail closed.
                                            log::warn!(
                                                "SchemaValidator unique check error \
                                                 on field {:?}: {}",
                                                rule.path,
                                                e
                                            );
                                            v.field_error(
                                                repo,
                                                &rule.path,
                                                WireFaultCode::UniqueViolation,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        // else: ctx.db() == None → unique probe skipped. This
                        // only happens on the raw-engine path with no tx
                        // threaded (legacy/unit callers). The autocommit path
                        // DOES thread an implicit tx (`run_implicit_batch_tx`),
                        // so ctx.db() is Some and the probe fires there too.
                        // The index-guard layer (`unique_write_lock`, HIGH-A)
                        // still enforces uniqueness physically even when this
                        // probe is skipped — see the contract block above.
                    }
                }
            }
        }

        v
    }

    fn fk_refs(&self) -> Vec<(IdPath, super::ForeignKeyRef)> {
        self.collect_fk_refs()
    }

    fn defaults(&self) -> Vec<(IdPath, QueryValue)> {
        self.collect_defaults()
    }

    /// ③.2c/③.2d: return declarative transform rules for this schema.
    ///
    /// Emits:
    /// - `ComputedDefault(expr)` for every rule whose `constraints.default`
    ///   is an expression `FilterValue` (③.2c — literal defaults live in
    ///   `defaults()` → fast `apply_defaults` path instead).
    /// - `(path, AutoNowAdd)` for every rule with `constraints.auto_now_add = true`
    ///   (③.2d — stamp `created_at` on INSERT when field is absent).
    /// - `(path, AutoNow)` for every rule with `constraints.auto_now = true`
    ///   (③.2d — stamp `updated_at` unconditionally on every write).
    fn transforms(&self) -> Vec<(IdPath, crate::validator::TransformSpec)> {
        let mut out = self.collect_computed_defaults();
        for rule in &self.rules {
            if rule.constraints.auto_now_add {
                out.push((
                    rule.path.clone(),
                    crate::validator::TransformSpec::AutoNowAdd,
                ));
            }
            if rule.constraints.auto_now {
                out.push((rule.path.clone(), crate::validator::TransformSpec::AutoNow));
            }
        }
        out
    }

    fn nullable_for_field(&self, field: shamir_query_types::read::FieldId) -> Option<bool> {
        // Only single-segment rule paths can match a bare field id.
        self.rules.iter().find_map(|r| {
            let segments = r.path.segments();
            let matches = segments.len() == 1 && segments[0] == field;
            if matches {
                Some(r.constraints.nullable)
            } else {
                None
            }
        })
    }

    fn as_schema_rules(&self) -> Option<&[FieldRule]> {
        Some(&self.rules)
    }
}

// ── helpers ───────────────────────────────────────────────────────────────────

/// Returns `true` when `fv` is a scalar literal that can be losslessly
/// converted to a [`QueryValue`] without evaluation.
///
/// The set of literal variants:
///   - `Null`, `Bool`, `Int`, `Float`, `String`, `Binary`, `Array`.
///
/// Everything else (`FieldRef`, `QueryRef`, `FnCall`, `Expr`, `Cond`,
/// `Param`) is an **expression** that requires evaluation at admission-time
/// → routed through `collect_computed_defaults()`. This holds regardless of
/// `resolve_filter_query` now evaluating `Expr`/`Cond` (#635): admission-time
/// default collection still needs to distinguish "static byte value known
/// now" from "requires record + interner + FilterContext to evaluate",
/// and `Expr`/`Cond` are squarely in the latter bucket.
pub(crate) fn is_literal_filter_value(fv: &FilterValue) -> bool {
    matches!(
        fv,
        FilterValue::Null
            | FilterValue::Bool(_)
            | FilterValue::Int(_)
            | FilterValue::Float(_)
            | FilterValue::String(_)
            | FilterValue::Binary(_)
            | FilterValue::Array(_)
    )
}

/// Convert a literal [`FilterValue`] to its [`QueryValue`] equivalent.
///
/// Only call this after confirming [`is_literal_filter_value`] is `true`;
/// expression variants return `None` as a safety guard.  The conversion is
/// shallow (Array items are recursively converted).
pub(crate) fn filter_value_to_query_value(fv: &FilterValue) -> Option<QueryValue> {
    match fv {
        FilterValue::Null => Some(QueryValue::Null),
        FilterValue::Bool(b) => Some(QueryValue::Bool(*b)),
        FilterValue::Int(i) => Some(QueryValue::Int(*i)),
        FilterValue::Float(f) => Some(QueryValue::F64(*f)),
        FilterValue::String(s) => Some(QueryValue::Str(s.clone())),
        FilterValue::Binary(b) => Some(QueryValue::Bin(b.clone())),
        FilterValue::Array(items) => {
            let qv_items: Option<Vec<QueryValue>> =
                items.iter().map(filter_value_to_query_value).collect();
            qv_items.map(QueryValue::List)
        }
        // Expression variants — not literals.
        _ => None,
    }
}
