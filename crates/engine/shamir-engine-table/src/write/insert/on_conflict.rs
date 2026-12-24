use crate::table_manager::TableManager;
use crate::validator_bound::{BatchFkCache, ValidatorFkCtx};
use crate::write::set::execute::project_query_value_by_ids;
use crate::write::write_helpers::validator_failure_to_db_error;
use crate::TableResolver;
use bytes::Bytes;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use shamir_engine_query::query::write::{ConflictAction, InsertOp, InsertedRecord, WriteResult};
use shamir_engine_validator::validator::WriteOp;
use shamir_index::base_index::index_definition::IndexDefinition;
use shamir_index::base_index::index_info_item::IndexInfoItem;
use shamir_index::state::IndexState;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::nesting_limit_in;
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::codecs::interned::record_view_to_query_value;
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use std::cell::RefCell;
use std::time::Instant;

// INSERT ON-CONFLICT SELECT (atomic get-or-create)

/// Bundled per-call parameters for [`TableManager::execute_insert_tx_on_conflict`].
pub(crate) struct OnConflictCtx<'a> {
    pub(super) op: &'a InsertOp,
    pub(super) target: &'a ResolvedConflictTarget,
    pub(super) return_result: bool,
    pub(super) resolver: Option<&'a dyn TableResolver>,
    pub(super) actor: &'a Actor,
    /// Request-scoped repo scope slot (§B) threaded into `ValidatorCtx`.
    pub(super) repo: u64,
    pub(super) start: Instant,
}

/// A validated `InsertOp.on_conflict` target: the one READY unique index
/// whose field SET equals `target` (order-independent; multiple exact
/// matches rejected as ambiguous). Declarative `unique` rules are admitted
/// via their backing single-field unique index — which must be a physical
/// UNIQUE index, not a regular index behind a schema `unique` rule (B.4).
pub(crate) struct ResolvedConflictTarget {
    /// Interned name of the matched unique index (probe key).
    pub(crate) name_interned: u64,
    /// The matched target's field ids (probe/presence checks — by id,
    /// never by name).
    pub(crate) fields: Vec<shamir_query_types::read::FieldId>,
    /// The index's interned field paths (probe key extraction).
    pub(crate) paths: Vec<IndexInfoItem>,
    /// Which index of that name was resolved.
    instance_epoch: u64,
}

impl TableManager {
    /// Resolve and validate `op.on_conflict` (None when absent; typed
    /// `DbError::Validation`, NO side effects). Contract: `target` non-empty,
    /// duplicate-free one-segment `IdPath`s, and the exact SET
    /// (order-independent) of exactly ONE READY unique index
    /// (subset/superset/ambiguous rejected). Declarative `unique` fields are
    /// admitted via their backing unique index; a regular-only backing is a
    /// typed refusal (B.4). Targets are compared BY FIELD ID — never by
    /// spelling.
    pub(crate) fn resolve_on_conflict_target(
        &self,
        op: &InsertOp,
    ) -> DbResult<Option<ResolvedConflictTarget>> {
        let Some(conflict) = op.on_conflict.as_ref() else {
            return Ok(None);
        };
        // `ConflictAction` has exactly one variant today; the match keeps
        // future actions a compile error here.
        match conflict.action {
            ConflictAction::Select => {}
        }

        if conflict.target.is_empty() {
            return Err(DbError::Validation(
                "on_conflict.target must be non-empty".to_string(),
            ));
        }
        let mut seen: FxHashSet<u64> = FxHashSet::default();
        for path in &conflict.target {
            // FK1 §A row 9: targets are nonempty distinct ONE-SEGMENT
            // columns in unique-index order — never dotted traversal. A
            // multi-segment target is a typed refusal, never flattened.
            if path.segments().len() != 1 {
                return Err(DbError::Validation(
                    "on_conflict.target must be one-segment field paths".to_string(),
                ));
            }
            let id = path.segments()[0].get();
            if !seen.insert(id) {
                return Err(DbError::Validation(format!(
                    "on_conflict.target contains duplicate field id {id}"
                )));
            }
        }

        let target_path: Vec<u64> = conflict
            .target
            .iter()
            .map(|path| path.segments()[0].get())
            .collect();

        // Exact SET match (order-independent) against READY unique index
        // definitions; more than one exact match is ambiguous — reject
        // (either index would answer the probe, but their postings are not
        // provably equivalent, so owner lookups stay unambiguous).
        // D2 nested-path rule: a composite unique index matches only when
        // EVERY path item is single-segment; nested (multi-segment) path
        // items are skipped, NEVER flattened.
        let mut matched: Option<IndexDefinition> = None;
        let t = &target_path;
        let mut target_sorted = target_path.clone();
        target_sorted.sort_unstable();
        let ready_unique = self
            .index_manager
            .iter_unique_indexes()
            .filter(|d| d.state == IndexState::Ready);
        for def in ready_unique {
            let mut def_ids: Vec<u64> = Vec::with_capacity(def.paths.len());
            let mut matchable = true;
            for item in &def.paths {
                if item.path.len() != 1 {
                    matchable = false;
                    break;
                }
                def_ids.push(item.path[0]);
            }
            if matchable {
                def_ids.sort_unstable();
                if def_ids == target_sorted {
                    if matched.is_some() {
                        return Err(DbError::Validation(format!(
                            "on_conflict.target {t:?} matches multiple ready unique indexes of \
                         table '{}'; the target must be unambiguous",
                            self.name()
                        )));
                    }
                    matched = Some(def);
                }
            }
        }
        if let Some(def) = matched {
            let fields = conflict
                .target
                .iter()
                .map(|path| path.segments()[0])
                .collect();
            return Ok(Some(ResolvedConflictTarget {
                name_interned: def.name_interned,
                fields,
                paths: def.paths.clone(),
                instance_epoch: def.instance_epoch,
            }));
        }

        // B.4 — a regular (non-unique) index backing is a typed refusal
        // naming the missing unique index: DDL's `validate_unique_indexes`
        // accepts regular indexes, so a `unique` rule can sit on a
        // regular-only field.
        for def in self.index_manager.iter_indexes() {
            if def.state != IndexState::Ready
                || def.paths.len() != 1
                || def.paths[0].path.len() != 1
                || target_sorted.len() != 1
                || def.paths[0].path[0] != target_sorted[0]
            {
                // Not a single-segment regular match; skip.
            } else {
                let name = def.name_interned.to_string();
                return Err(DbError::Validation(format!(
                    "on_conflict.target {t:?} of table '{}' is backed only by the REGULAR \
                 index {name}; on_conflict requires a ready UNIQUE index over the same \
                 field set (a regular index cannot arbitrate conflicts)",
                    self.name()
                )));
            }
        }

        // No ready unique index matched; mention the schema-rule surface.
        let mut rule_ids: Vec<Vec<u64>> = Vec::new();
        if let Some(registry) = self.validator_registry_ref() {
            for binding in self.validator_bindings().iter() {
                if let Some(validator) = registry.get_by_id(&binding.validator_id) {
                    if let Some(rules) = validator.as_schema_rules() {
                        rule_ids.extend(
                            rules
                                .iter()
                                .map(|r| r.path.segments().iter().map(|id| id.get()).collect()),
                        );
                    }
                }
            }
        }
        let rules_note = if rule_ids.is_empty() {
            String::new()
        } else {
            format!(
                "; schema rules bound: {rule_ids:?} — a schema `unique` rule alone is NOT \
                 sufficient: DDL only verifies a backing index exists, the target still \
                 requires a ready UNIQUE index"
            )
        };
        Err(DbError::Validation(format!(
            "on_conflict.target {t:?} is not exactly the field set of a ready unique \
             index of table '{}'{rules_note}",
            self.name()
        )))
    }

    /// Msgpack `BIN` encoding of `K(F)` (FK1 §A): the smallest of 1/2/4/8
    /// little-endian bytes that holds `F`.
    fn field_key_bytes(out: &mut Vec<u8>, id: u64) {
        let width = if id <= u8::MAX as u64 {
            1
        } else if id <= u16::MAX as u64 {
            2
        } else if id <= u32::MAX as u64 {
            4
        } else {
            8
        };
        let key = &id.to_le_bytes()[..width];
        if key.len() == 1 {
            out.push(0xc4);
            out.push(1);
        } else if key.len() == 2 {
            out.push(0xc4);
            out.push(2);
        } else if key.len() == 4 {
            out.push(0xc5);
            out.extend_from_slice(&4u16.to_be_bytes());
        } else {
            out.push(0xc6);
            out.extend_from_slice(&8u32.to_be_bytes());
        }
        out.extend_from_slice(key);
    }

    /// Build a TARGET-ONLY probe row from a validated input record: a
    /// byte-compatible msgpack map containing exactly the target fields,
    /// keyed by their `FieldId` storage keys, with values spliced verbatim
    /// from the record bytes (no decode, no intern).
    fn build_probe_bytes(
        view: &RecordView<'_>,
        target: &ResolvedConflictTarget,
    ) -> DbResult<Bytes> {
        let mut out = Vec::new();
        let n = target.fields.len();
        if n <= 15 {
            out.push(0x80 | n as u8);
        } else if n <= u16::MAX as usize {
            out.push(0xde);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        } else {
            return Err(DbError::Validation(
                "on_conflict.target exceeds the msgpack map capacity".to_string(),
            ));
        }
        for field in &target.fields {
            let Some(value_bytes) = view.field_value_bytes(InternerKey::new(field.get())) else {
                return Err(DbError::Validation(format!(
                    "on_conflict record is missing target field id {}",
                    field.get()
                )));
            };
            Self::field_key_bytes(&mut out, field.get());
            out.extend_from_slice(value_bytes);
        }
        Ok(Bytes::from(out))
    }

    // Probe the TARGET key: return the committed posting owner and any
    // earlier staged claim of this tx (`held`) separately.
    async fn probe_owner(
        &self,
        target: &ResolvedConflictTarget,
        view: &RecordView<'_>,
        held: &FxHashMap<Bytes, RecordId>,
    ) -> DbResult<(Option<RecordId>, Option<RecordId>)> {
        match self
            .index_manager
            .probe_unique_posting(target.name_interned, view)
            .await?
        {
            Some((committed_owner, key)) => Ok((committed_owner, held.get(&key).copied())),
            None => Ok((None, None)),
        }
    }

    /// Refuse a target whose index was dropped, renamed or created again
    /// since it was resolved: its postings may arbitrate other fields. The
    /// caller holds writers out of DDL.
    pub(crate) fn check_conflict_target_current(
        &self,
        target: &ResolvedConflictTarget,
    ) -> DbResult<()> {
        let current = self
            .index_manager
            .get_unique_index_definition(target.name_interned)
            .is_some_and(|def| def.instance_epoch == target.instance_epoch);
        if current {
            return Ok(());
        }
        Err(DbError::Validation(format!(
            "on_conflict.target: the unique index of table '{}' changed while the insert \
             ran; retry",
            self.name()
        )))
    }

    /// Full tx INSERT for `InsertOp.on_conflict` (`ConflictAction::Select`)
    /// over the id-keyed row channel (`op.records_idmsgpack`, FK1 §8).
    ///
    /// Phase A probes each record FIRST via a TARGET-ONLY projection against
    /// committed state, earlier staged claims of this tx (`tx.unique_guards`),
    /// and same-op duplicates; absent candidates are validated BEFORE any
    /// staging; Phase B stages the ORIGINAL bytes in ONE
    /// `insert_tx_many_bytes` call (row errors stage nothing). A failed
    /// attempt leaks NOTHING (rows are id-keyed: no interner writes at all).
    /// `affected` counts inserted rows only.
    ///
    /// B.1 — the probe→stage interval is CLOSED by lock, not retried (see the
    /// F-48b writer-barrier posture). B.3 — `begin_write_barrier` is
    /// deliberately NOT used mid-op; Phase-A validators are read-only.
    pub(crate) async fn execute_insert_tx_on_conflict(
        &self,
        ctx: OnConflictCtx<'_>,
        tx: &mut shamir_tx::TxContext,
    ) -> DbResult<WriteResult> {
        let op = ctx.op;
        let target = ctx.target;
        let return_result = ctx.return_result;
        let resolver = ctx.resolver;
        let actor = ctx.actor;
        let repo = ctx.repo;
        let start = ctx.start;
        let interner = self.interner().get().await?;
        let fk_cache = BatchFkCache::new();

        // B.1/B.3 — writer barrier posture (F-48b): enter the drain set
        // BEFORE reading the barrier flag; on the slow path exit it and hold
        // `unique_write_lock` across Phases A+B (always set here).
        let mut drain_guard = Some(self.writer_drain.enter_writer());
        let _uwl = if self.needs_write_barrier() {
            drop(drain_guard.take());
            Some(self.unique_write_lock.lock().await)
        } else {
            None
        };
        self.check_conflict_target_current(target)?;
        // Existing = conflict resolved; Insert(slot) = the absent candidate
        // at pending[slot] (or its same-target duplicate).
        enum Plan {
            Existing { id: RecordId, bytes: Bytes },
            Insert(usize),
            Duplicate(usize),
        }
        let mut plans: Vec<Plan> = Vec::with_capacity(op.records_idmsgpack.len());
        // Per-candidate pending insert slot: the ORIGINAL validated bytes.
        let mut pending: Vec<Bytes> = Vec::with_capacity(op.records_idmsgpack.len());
        let mut pending_by_canonical: FxHashMap<Vec<u8>, usize> = FxHashMap::default();
        // Unique keys this tx already claims on this table. Nothing adds to
        // them before Phase B; of several claims of a key the first counts.
        let token = self.table_token();
        let mut held: FxHashMap<Bytes, RecordId> = FxHashMap::default();
        for guard in tx.unique_guards.iter().filter(|g| g.table_token == token) {
            held.entry(guard.index_key.clone()).or_insert(guard.owner);
        }

        // Same reserved-marker / structural preflight as the regular
        // id-keyed INSERT path — the conflict branch is NOT a weaker lane.
        let name_cache: RefCell<FxHashMap<u64, Option<std::sync::Arc<str>>>> =
            RefCell::new(FxHashMap::default());
        for (i, buf) in op.records_idmsgpack.iter().enumerate() {
            // Decoded first: an over-deep record must be refused as such.
            let dval: DVal =
                wire_decode(buf.as_ref()).map_err(|e| match nesting_limit_in(&e.to_string()) {
                    Some(limit) => DbError::NestingTooDeep { limit },
                    None => DbError::Validation(format!(
                        "on_conflict record {i}: malformed record bytes: {e}"
                    )),
                })?;
            let view = RecordView::new(buf.as_ref()).map_err(|e| {
                DbError::Validation(format!(
                    "on_conflict record {i}: malformed record bytes: {e}"
                ))
            })?;
            shamir_types::codecs::interned::validate_keys_resolve_interner(&view, interner)
                .map_err(|e| {
                    DbError::Validation(format!(
                        "on_conflict record {i}: unresolved interner key — {e}"
                    ))
                })?;
            crate::write::insert::execute::reject_reserved_marker_keys(
                &view,
                interner,
                &name_cache,
                i,
            )?;
            crate::write::insert::execute::reject_nonliteral_values(&dval, None, i)?;
            let probe_bytes = Self::build_probe_bytes(&view, target)?;
            let probe_view = RecordView::new(probe_bytes.as_ref())
                .map_err(|e| DbError::Codec(format!("on_conflict probe RecordView: {e}")))?;
            let canonical = shamir_index::base_index::index_keys::canonical_from_record(
                &probe_view,
                &target.paths,
            );
            let mut plan: Option<Plan> = None;
            if let Some(canonical) = canonical.as_ref() {
                // Same-op duplicate of a pending absent candidate.
                if let Some(slot) = pending_by_canonical.get(canonical) {
                    plan = Some(Plan::Duplicate(*slot));
                }
            }
            if plan.is_none() && canonical.is_some() {
                let (committed_owner, guard_owner) =
                    self.probe_owner(target, &probe_view, &held).await?;
                if let Some(owner) = committed_owner.or(guard_owner) {
                    if let Some(bytes) = self.read_one_tx_bytes(owner, Some(tx)).await? {
                        plan = Some(Plan::Existing { id: owner, bytes });
                    } else {
                        // A staged removal frees this key within the tx and
                        // must not be overridden by a committed-state read.
                        let staged_removed = tx
                            .write_set
                            .get(&self.table_token())
                            .and_then(|staging| staging.staged_op(owner.as_bytes()))
                            .is_some_and(|kind| {
                                matches!(kind, shamir_tx::staging_store::StagedKind::Removed)
                            });
                        // An implicit batch may have begun before the owner
                        // committed. Its unique-index probe runs under UWL
                        // against current state, so use that same committed
                        // state for resolving the owner. Interactive txs
                        // remain strictly snapshot-bound.
                        if tx.implicit && !staged_removed {
                            if let Some(bytes) = self.read_one_tx_bytes(owner, None).await? {
                                plan = Some(Plan::Existing { id: owner, bytes });
                            }
                        }
                    }
                    // Otherwise the owner was staged-removed in this tx, or
                    // an explicit tx cannot see it at its snapshot: key is
                    // treated as available and normal staging/validation
                    // decides whether the unique claim is viable.
                }
            }
            // Proven absent — validate THIS row only (errors abort the
            // whole op before ANY staging). Rows are id-keyed: staged
            // verbatim, no defaults/transforms/interning on this path.
            if plan.is_none() {
                shamir_types::codecs::interned::collect_referenced_ids_from_view(
                    &view,
                    &mut tx.referenced_interner_ids,
                );
                self.run_validators_views(
                    WriteOp::Insert,
                    Some(&view),
                    None,
                    actor,
                    tx,
                    ValidatorFkCtx {
                        repo,
                        repo_name: Some(op.insert_into.repo.as_str()),
                        resolver,
                        fk_cache: Some(&fk_cache),
                    },
                )
                .await
                .map_err(validator_failure_to_db_error)?;
                if let Some(c) = canonical.as_ref() {
                    pending_by_canonical.insert(c.clone(), pending.len());
                }
                pending.push(Bytes::copy_from_slice(buf.as_ref()));
                plan = Some(Plan::Insert(pending.len() - 1));
            }
            plans.push(plan.expect("plan set by both branches above"));
        }

        // Phase B: ONE batched stage of all absent candidates. B.1: the
        // probe→stage interval is serialized by `unique_write_lock`, so a
        // stage-time `DuplicateKey` here can only name a DIFFERENT unique
        // index — it propagates untouched.
        let mut slot_ids: Vec<RecordId> = Vec::with_capacity(pending.len());
        if !pending.is_empty() {
            slot_ids = self.insert_tx_many_bytes(&pending, tx).await?;
        }
        drop(_uwl);
        drop(drain_guard);

        // Phase C: resolve rows in input order.
        if !slot_ids.is_empty() {
            self.mark_staged_ids_captured(tx);
        }
        let mut affected: u64 = 0;
        let mut records: Vec<InsertedRecord> = Vec::new();
        let decode_existing = |bytes: &Bytes| -> DbResult<QueryValue> {
            let view = RecordView::new(bytes.as_ref()).map_err(|e| {
                DbError::Validation(format!("on_conflict: malformed row bytes: {e}"))
            })?;
            Ok(record_view_to_query_value(&view, interner)?)
        };
        for plan in plans {
            match plan {
                Plan::Existing { id, bytes } => {
                    if return_result {
                        let fields = decode_existing(&bytes)?;
                        records.push(InsertedRecord {
                            id: Some(id),
                            fields,
                        });
                    }
                }
                Plan::Insert(slot) => {
                    let rid = slot_ids[slot];
                    affected += 1;
                    if return_result {
                        let fields = decode_existing(&pending[slot])?;
                        records.push(InsertedRecord {
                            id: Some(rid),
                            fields,
                        });
                    }
                }
                Plan::Duplicate(slot) => {
                    let rid = slot_ids[slot];
                    let bytes = self
                        .read_one_tx_bytes(rid, Some(tx))
                        .await?
                        .ok_or_else(|| {
                            DbError::Validation(
                                "on_conflict: same-op staged row vanished".to_string(),
                            )
                        })?;
                    if return_result {
                        let fields = decode_existing(&bytes)?;
                        records.push(InsertedRecord {
                            id: Some(rid),
                            fields,
                        });
                    }
                }
            }
        }
        // Optional RETURNING projection — applies to existing rows too;
        // one-segment field targets matched by `FieldId`.
        if return_result {
            if let Some(fields) = op.select.as_ref().and_then(|s| s.fields.as_ref()) {
                let ids: Vec<u64> = fields
                    .iter()
                    .filter_map(|t| match t {
                        shamir_query_types::read::FieldTarget::Source(p) => {
                            p.segments().first().map(|id| id.get())
                        }
                        _ => None,
                    })
                    .collect();
                for rec in records.iter_mut() {
                    rec.fields = project_query_value_by_ids(rec.fields.clone(), interner, &ids);
                }
            }
        }
        Ok(WriteResult {
            affected,
            records,
            execution_time_us: start.elapsed().as_micros() as u64,
        })
    }
}
