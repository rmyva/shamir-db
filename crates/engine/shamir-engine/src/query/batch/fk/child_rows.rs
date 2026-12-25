//! What the foreign-key rules share: the keys of the parent rows a command
//! touches, and the child rows that hold one of these keys.
//!
//! Every rule reads rows the same way, so a row that cannot be decoded stops
//! the command whatever the rule is: nobody can tell whether it refers to a
//! row that is about to go.

use std::collections::BTreeSet;

use bytes::Bytes;
use futures::StreamExt;
use smallvec::SmallVec;

use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchError;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::TableRef;
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::TxContext;
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::{scalar_ref_numeric_eq, RecordRef, RecordView, ScalarRef};
use shamir_types::types::numeric_key::numeric_eq_values;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use super::reverse_fk_scan::build_reverse_fk_entries;
use crate::query::batch::exec_scope::is_request_cancelled;
use crate::query::batch::BatchResolver;
use crate::repo::fk_reverse_cache::ReverseFkEntry;
use crate::table::record_cow::RecordCow;
use crate::table::TableManager;

const SCAN_BATCH: usize = 1000;

/// Keys of parent rows; a null refers to nothing and is never among them.
pub(super) type Keys = shamir_collections::TFxSet<QueryValue>;

/// Keys of parent rows by the parent field that holds them.
pub(super) type KeysByField = shamir_collections::TFxMap<u64, Keys>;

/// Which rule runs, for error codes and messages.
#[derive(Clone, Copy)]
pub(super) struct Rule<'a> {
    pub(super) code: &'static str,
    pub(super) alias: &'a str,
}

impl Rule<'_> {
    pub(super) fn error(&self, what: &str, error: &DbError) -> BatchError {
        if is_request_cancelled(error) {
            return BatchError::Cancelled;
        }
        BatchError::QueryError {
            alias: self.alias.to_string(),
            message: format!("{}: {what}: {error}", self.code),
            code: Some(self.code.to_string()),
        }
    }

    /// The refusal of more rows than the transaction may hold.
    pub(super) fn too_large(&self, error: &DbError) -> BatchError {
        BatchError::query_coded(self.alias, "tx_too_large", error.to_string())
    }

    /// Every foreign key of the repository that refers to `parent`, from the
    /// cached map; the first call after a schema change rebuilds it.
    pub(super) async fn references(
        &self,
        resolver: &dyn BatchResolver,
        parent: &TableRef,
    ) -> Result<std::sync::Arc<[ReverseFkEntry]>, BatchError> {
        let repo = resolver
            .resolve_repo(&parent.repo)
            .await
            .map_err(|e| self.error(&format!("resolve_repo({})", parent.repo), &e))?;
        let repo_name = parent.repo.clone();
        let snapshot = repo
            .fk_reverse_cache()
            .get_or_build_snapshot(|| {
                // Called again when the schema changed during the scan.
                let repo_name = repo_name.clone();
                async move { build_reverse_fk_entries(resolver, &repo_name).await }
            })
            .await
            .map_err(|e| self.error("reverse-FK scan failed", &e))?;
        Ok(snapshot.by_parent(&parent.table))
    }

    pub(super) async fn child_table(
        &self,
        resolver: &dyn BatchResolver,
        repo: &str,
        name: &str,
    ) -> Result<TableManager, BatchError> {
        resolver
            .resolve(&TableRef::with_repo(repo, name))
            .await
            .map_err(|e| self.error(&format!("cannot resolve child table '{name}'"), &e))
    }

    /// Rows of `table`, as `tx` sees them, that hold one of `probes`, with the
    /// numbers of the probes they hold. `first_only` stops at the first row.
    ///
    /// `level` names the rows in messages.
    pub(super) async fn rows_holding(
        &self,
        table: &TableManager,
        probes: &[Probe<'_>],
        first_only: bool,
        level: &str,
        tx: &TxContext,
    ) -> Result<Vec<ChildRow>, BatchError> {
        // Constructed whether it is polled or not: it registers the scan of a
        // serializable transaction.
        let stream = table.list_stream_tx(Some(tx), SCAN_BATCH);
        // Whatever the isolation, a commit of another writer into this table
        // conflicts with this one. Recorded before any row is looked at.
        tx.record_ri_barrier(table.table_token());

        let probes: Vec<PreparedProbe<'_>> = probes.iter().map(PreparedProbe::new).collect();
        let mut found = Vec::new();

        let candidates = indexed_candidates(table, &probes, tx)
            .await
            .map_err(|e| self.error(&format!("{level} index lookup failed"), &e))?;
        if let Some(candidates) = candidates {
            for id in candidates {
                // The index knows committed rows only: the row is read as this
                // transaction sees it.
                let bytes = table.read_one_tx_bytes(id, Some(tx)).await.map_err(|e| {
                    self.error(&format!("{level} index fast-path re-read failed"), &e)
                })?;
                let Some(bytes) = bytes else { continue };
                let held = held_probes(&bytes, &probes)
                    .map_err(|e| self.error(&format!("{level} scan failed"), &e))?;
                if !held.is_empty() {
                    let size = bytes.len();
                    found.push(ChildRow { id, size, held });
                    if first_only {
                        break;
                    }
                }
            }
            return Ok(found);
        }

        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            let batch = batch.map_err(|e| self.error(&format!("{level} scan failed"), &e))?;
            for (id, row) in batch {
                let (size, held) = row_bytes(row)
                    .and_then(|bytes| Ok((bytes.len(), held_probes(&bytes, &probes)?)))
                    .map_err(|e| self.error(&format!("{level} scan failed"), &e))?;
                if !held.is_empty() {
                    found.push(ChildRow { id, size, held });
                    if first_only {
                        return Ok(found);
                    }
                }
            }
        }
        Ok(found)
    }
}

/// A key looked for in one field of a child table.
#[derive(Clone, Copy)]
pub(super) struct Probe<'a> {
    pub(super) path: &'a IdPath,
    pub(super) key: &'a QueryValue,
}

/// A child row and the numbers of the probes it holds.
pub(super) struct ChildRow {
    pub(super) id: RecordId,
    /// Bytes of the stored row, for the limit on what an action rewrites.
    pub(super) size: usize,
    pub(super) held: SmallVec<[usize; 2]>,
}

struct PreparedProbe<'a> {
    path: SmallVec<[InternerKey; 2]>,
    key: &'a QueryValue,
}

impl<'a> PreparedProbe<'a> {
    fn new(probe: &Probe<'a>) -> Self {
        Self {
            path: probe
                .path
                .segments()
                .iter()
                .map(|segment| InternerKey::new(segment.get()))
                .collect(),
            key: probe.key,
        }
    }
}

/// Ids of the rows that may hold a probe, or `None` when only a scan can tell:
/// a nested field, no index on a field, an index that is being dropped.
async fn indexed_candidates(
    table: &TableManager,
    probes: &[PreparedProbe<'_>],
    tx: &TxContext,
) -> DbResult<Option<BTreeSet<RecordId>>> {
    let staged = tx.write_set.get(&table.table_token());
    let mut candidates = BTreeSet::new();
    for probe in probes {
        let [field] = probe.path.as_slice() else {
            return Ok(None);
        };
        let Some(key) = scalar_to_inner(probe.key) else {
            return Ok(None);
        };
        let Some(index) = table.plan_equality_index(&[field.id()]) else {
            return Ok(None);
        };
        let Some(ids) = table
            .lookup_equal(index, std::slice::from_ref(&key))
            .await?
        else {
            return Ok(None);
        };
        candidates.extend(ids.iter().copied());
        // Rows this transaction wrote are not in the index yet.
        if let Some(staged) = staged {
            for (id, _) in staged.probe_field(field, probe.key) {
                candidates.extend(RecordId::try_from_bytes(id.as_ref()));
            }
        }
    }
    Ok(Some(candidates))
}

fn held_probes(row: &Bytes, probes: &[PreparedProbe<'_>]) -> DbResult<SmallVec<[usize; 2]>> {
    let mut held = SmallVec::new();
    let row = Row::decode(row)?;
    for (number, probe) in probes.iter().enumerate() {
        if row.holds(&probe.path, probe.key)? {
            held.push(number);
        }
    }
    Ok(held)
}

/// The keys the given parent rows hold in `fields`.
pub(super) fn keys_of(rows: &[(RecordId, Bytes)], fields: &[u64]) -> DbResult<KeysByField> {
    let mut keys = KeysByField::default();
    for &field in fields {
        keys.entry(field).or_default();
    }
    for (_, bytes) in rows {
        let row = Row::decode(bytes)?;
        for (&field, held) in &mut keys {
            let path = [InternerKey::new(field)];
            let key = row.leaf(&path)?.as_ref().and_then(inner_to_scalar);
            held.extend(key.filter(|key| !matches!(key, QueryValue::Null)));
        }
    }
    keys.retain(|_, held| !held.is_empty());
    Ok(keys)
}

/// A row that is decoded once, whatever number of keys it is compared with.
enum Row<'a> {
    View(RecordView<'a>),
    /// Not a map.
    Tree(InnerValue),
}

impl<'a> Row<'a> {
    fn decode(bytes: &'a Bytes) -> DbResult<Self> {
        if let Ok(view) = RecordView::new(bytes) {
            return Ok(Self::View(view));
        }
        InnerValue::from_bytes(bytes.clone())
            .map(Self::Tree)
            .map_err(|e| DbError::Codec(format!("row decode failed: {e}")))
    }

    /// The view decodes on demand, so a damaged body shows only here.
    fn check(&self, path: &[InternerKey]) -> DbResult<()> {
        if let (Self::View(view), Some(lead)) = (self, path.first()) {
            view.get_with_err(lead.clone())
                .map_err(|e| DbError::Codec(e.to_string()))?;
        }
        Ok(())
    }

    fn leaf(&self, path: &[InternerKey]) -> DbResult<Option<InnerValue>> {
        self.check(path)?;
        Ok(match self {
            Self::View(view) => view.materialize_at(path),
            Self::Tree(tree) => tree.materialize_at(path),
        })
    }

    /// Whether the field at the whole `path` equals `key`. Numbers are equal
    /// by value, whatever their types, and exactly.
    fn holds(&self, path: &[InternerKey], key: &QueryValue) -> DbResult<bool> {
        self.check(path)?;
        let scalar = match self {
            Self::View(view) => view.scalar_at(path),
            Self::Tree(tree) => tree.scalar_at(path),
        };
        if let Some(scalar) = scalar {
            return Ok(scalar_ref_matches_qv(&scalar, key));
        }
        // Decimals and big integers are no borrowed scalars.
        Ok(self
            .leaf(path)?
            .as_ref()
            .and_then(inner_to_scalar)
            .is_some_and(|leaf| numeric_eq_values(&leaf, key)))
    }
}

pub(crate) fn scalar_ref_matches_qv(actual: &ScalarRef<'_>, value: &QueryValue) -> bool {
    scalar_ref_numeric_eq(*actual, value)
}

fn row_bytes(row: RecordCow) -> DbResult<Bytes> {
    match row {
        RecordCow::Borrowed(bytes) => Ok(bytes),
        RecordCow::Owned(tree) => tree
            .to_bytes()
            .map_err(|e| DbError::Codec(format!("row encode failed: {e}"))),
    }
}

fn inner_to_scalar(leaf: &InnerValue) -> Option<QueryValue> {
    match leaf {
        InnerValue::Null => Some(QueryValue::Null),
        InnerValue::Bool(b) => Some(QueryValue::Bool(*b)),
        InnerValue::Int(i) => Some(QueryValue::Int(*i)),
        InnerValue::F64(f) => Some(QueryValue::F64(*f)),
        InnerValue::Str(s) => Some(QueryValue::Str(s.clone())),
        InnerValue::Bin(b) => Some(QueryValue::Bin(b.clone())),
        InnerValue::Dec(d) => Some(QueryValue::Dec(*d)),
        InnerValue::Big(b) => Some(QueryValue::Big(b.clone())),
        _ => None,
    }
}

/// The stored form of a scalar; `None` for a container.
pub(super) fn scalar_to_inner(value: &QueryValue) -> Option<InnerValue> {
    match value {
        QueryValue::Null => Some(InnerValue::Null),
        QueryValue::Bool(b) => Some(InnerValue::Bool(*b)),
        QueryValue::Int(i) => Some(InnerValue::Int(*i)),
        QueryValue::F64(f) => Some(InnerValue::F64(*f)),
        QueryValue::Str(s) => Some(InnerValue::Str(s.clone())),
        QueryValue::Bin(b) => Some(InnerValue::Bin(b.clone())),
        QueryValue::Dec(d) => Some(InnerValue::Dec(*d)),
        QueryValue::Big(b) => Some(InnerValue::Big(b.clone())),
        _ => None,
    }
}

/// Whether the schema of `table` lets `field` be null. Without a schema that
/// says so the answer is no.
pub(super) fn field_is_nullable(table: &TableManager, field: FieldId) -> bool {
    let Some(registry) = table.validator_registry_ref() else {
        return false;
    };
    table
        .validator_bindings()
        .iter()
        .filter_map(|binding| registry.get_by_id(&binding.validator_id))
        .find_map(|validator| validator.nullable_for_field(field))
        .unwrap_or(false)
}

/// Refuses SET NULL on a field that must have a value.
pub(super) async fn require_nullable(
    alias: &str,
    table: &TableManager,
    path: &IdPath,
) -> Result<(), BatchError> {
    let nullable = path
        .segments()
        .last()
        .is_some_and(|field| field_is_nullable(table, *field));
    if nullable {
        return Ok(());
    }
    Err(BatchError::query_coded(
        alias,
        "set_null_requires_nullable",
        format!(
            "SET NULL FK on '{}.{}' requires a nullable field",
            table.name(),
            path_label(table, path).await
        ),
    ))
}

/// `path` in names, for messages; a field without a name shows its number.
pub(super) async fn path_label(table: &TableManager, path: &IdPath) -> String {
    let interner = table.interner().get().await.ok();
    path.segments()
        .iter()
        .map(|segment| {
            interner
                .and_then(|names| names.get_str(&InternerKey::new(segment.get())))
                .map_or_else(|| format!("#{}", segment.get()), |name| name.to_string())
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Write `value` into the foreign key at `path` of a child row.
pub(super) async fn write_key(
    rule: Rule<'_>,
    table: &TableManager,
    id: RecordId,
    path: &IdPath,
    value: InnerValue,
    tx: &mut TxContext,
) -> Result<(), BatchError> {
    // Only a top-level field can be written in place.
    let [field] = path.segments() else {
        return Err(BatchError::query_coded(
            rule.alias.to_string(),
            "fk_nested_path_write_unsupported",
            format!(
                "a foreign key inside a nested object ('{}.{}') cannot be changed by a \
                 referential action",
                table.name(),
                path_label(table, path).await
            ),
        ));
    };
    let old_bytes = table
        .read_one_tx_bytes(id, Some(&*tx))
        .await
        .map_err(|e| rule.error("child read failed", &e))?
        // Seen by the scan and not by this transaction: committed after it began.
        .ok_or_else(|| {
            BatchError::query_coded(
                rule.alias,
                "tx_conflict",
                format!(
                    "a row of '{}' was written by another transaction",
                    table.name()
                ),
            )
        })?;
    let new_bytes =
        with_field(&old_bytes, *field, value).map_err(|e| rule.error("child merge failed", &e))?;
    table
        .update_tx_bytes(id, &old_bytes, new_bytes, tx, false)
        .await
        .map_err(|e| rule.error("child update failed", &e))
        .map(|_| ())
}

fn with_field(row: &Bytes, field: FieldId, value: InnerValue) -> DbResult<Bytes> {
    let mut tree =
        InnerValue::from_bytes(row.clone()).map_err(|e| DbError::Codec(e.to_string()))?;
    if let InnerValue::Map(fields) = &mut tree {
        fields.insert(InternerKey::new(field.get()), value);
    }
    tree.to_bytes().map_err(|e| DbError::Codec(e.to_string()))
}

pub(super) fn action_name(action: FkAction) -> &'static str {
    match action {
        FkAction::NoAction => "no_action",
        FkAction::Restrict => "restrict",
        FkAction::Cascade => "cascade",
        FkAction::SetNull => "set_null",
    }
}
