use bytes::Bytes;
use num_bigint::BigInt;

use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchError;
use shamir_query_types::read::IdPath;
use shamir_query_types::write::DVal;
use shamir_query_types::TableRef;
use shamir_tx::TxContext;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::batch::fk::child_rows::{
    action_name, keys_of, path_label, require_nullable, scalar_to_inner, Keys, Probe, Rule,
};
use crate::query::batch::BatchResolver;
use crate::repo::fk_reverse_cache::ReverseFkEntry;
use crate::table::TableManager;
use shamir_engine_table::RowBudget;

/// A new key for one child row.
pub(super) struct KeyChange {
    pub(super) table: TableManager,
    pub(super) id: RecordId,
    pub(super) path: IdPath,
    pub(super) key: InnerValue,
}

/// Every child row that gets a new key, in the order of application.
pub(crate) struct FkUpdatePlan {
    pub(super) changes: Vec<KeyChange>,
}

/// One referred field of one table that takes `new` where it held one of `old`.
struct Rekeyed {
    table: TableRef,
    field: u64,
    old: Keys,
    new: QueryValue,
}

/// Plan what writing `set` into `rows` of `parent` does to child rows.
pub(crate) async fn plan_fk_on_update(
    resolver: &dyn BatchResolver,
    parent: &TableRef,
    set: &DVal,
    rows: &[(RecordId, Bytes)],
    alias: &str,
    tx: &TxContext,
) -> Result<FkUpdatePlan, BatchError> {
    let rule = Rule {
        code: "fk_on_update",
        alias,
    };
    let mut planner = Planner {
        resolver,
        rule,
        tx,
        changes: Vec::new(),
        waiting: Vec::new(),
        seen: Default::default(),
        budget: RowBudget::of(tx),
    };
    // The rows of the command are held all the while.
    for (_, bytes) in rows {
        planner
            .budget
            .charge(bytes.len())
            .map_err(|e| rule.too_large(&e))?;
    }
    planner.begin(parent, set, rows).await?;
    while let Some(next) = planner.waiting.pop() {
        planner.children_of(next).await?;
    }
    Ok(FkUpdatePlan {
        changes: planner.changes,
    })
}

struct Planner<'a> {
    resolver: &'a dyn BatchResolver,
    rule: Rule<'a>,
    tx: &'a TxContext,
    changes: Vec<KeyChange>,
    /// Fields whose children are not looked at yet.
    waiting: Vec<Rekeyed>,
    /// Keys already followed, by table and field: references may form a ring.
    seen: shamir_collections::TFxSet<(String, u64, QueryValue)>,
    /// Bytes of the rows the command and its actions change.
    budget: RowBudget,
}

impl Planner<'_> {
    /// Find the referred fields `set` changes and the keys they held.
    async fn begin(
        &mut self,
        parent: &TableRef,
        set: &DVal,
        rows: &[(RecordId, Bytes)],
    ) -> Result<(), BatchError> {
        let DVal::Map(set_fields) = set else {
            return Ok(());
        };
        if set_fields.is_empty() || rows.is_empty() {
            return Ok(());
        }
        let references = self.rule.references(self.resolver, parent).await?;
        let acting: Vec<&ReverseFkEntry> = references
            .iter()
            .filter(|reference| {
                reference.on_update != FkAction::NoAction
                    && set_fields.contains_key(&reference.parent_ref_field)
            })
            .collect();
        if acting.is_empty() {
            return Ok(());
        }
        // The table refuses such a value only after the children are written,
        // and an interactive transaction keeps what a failed batch staged.
        if !is_finite(set) {
            return Err(BatchError::query_coded(
                self.rule.alias,
                "validation",
                "a non-finite float (NaN or infinity) cannot be stored".to_string(),
            ));
        }
        let fields: Vec<u64> = acting
            .iter()
            .map(|reference| reference.parent_ref_field.get())
            .collect();
        let mut keys =
            keys_of(rows, &fields).map_err(|e| self.rule.error("parent scan failed", &e))?;
        for reference in acting {
            let field = reference.parent_ref_field;
            let Some(new) = set_fields.get(&field).and_then(plain_value) else {
                return Err(BatchError::query_coded(
                    self.rule.alias,
                    "fk_update_unsupported_new_value",
                    format!(
                        "ON UPDATE {}: cannot propagate non-scalar/computed new value \
                         for a foreign-key parent field",
                        action_name(reference.on_update),
                    ),
                ));
            };
            // Several references may share the field: it is followed once.
            if let Some(old) = keys.remove(&field.get()) {
                self.follow(parent.clone(), field.get(), old, new);
            }
        }
        Ok(())
    }

    fn follow(&mut self, table: TableRef, field: u64, mut old: Keys, new: QueryValue) {
        old.retain(|key| {
            *key != new && self.seen.insert((table.table.clone(), field, key.clone()))
        });
        if !old.is_empty() {
            self.waiting.push(Rekeyed {
                table,
                field,
                old,
                new,
            });
        }
    }

    /// Plan the rows that refer to a field whose key changes.
    async fn children_of(&mut self, parent: Rekeyed) -> Result<(), BatchError> {
        let references = self.rule.references(self.resolver, &parent.table).await?;
        for reference in references
            .iter()
            .filter(|reference| reference.parent_ref_field.get() == parent.field)
        {
            let key = match reference.on_update {
                FkAction::NoAction => continue,
                FkAction::SetNull => QueryValue::Null,
                FkAction::Restrict | FkAction::Cascade => parent.new.clone(),
            };
            let restrict = reference.on_update == FkAction::Restrict;
            let child = self
                .rule
                .child_table(self.resolver, &parent.table.repo, &reference.child_table)
                .await?;
            let path = &reference.child_field;
            let old: Vec<&QueryValue> = parent.old.iter().collect();
            let probes: Vec<Probe<'_>> = old.iter().map(|&key| Probe { path, key }).collect();
            let holding = self
                .rule
                .rows_holding(&child, &probes, restrict, "child", self.tx)
                .await?;
            if holding.is_empty() {
                continue;
            }
            if restrict {
                return Err(BatchError::query_coded(
                    self.rule.alias,
                    "fk_restrict",
                    format!(
                        "cannot update '{}': value still referenced by '{}.{}'",
                        parent.table.table,
                        reference.child_table,
                        path_label(&child, path).await,
                    ),
                ));
            }
            if reference.on_update == FkAction::SetNull {
                require_nullable(self.rule.alias, &child, path).await?;
            }
            let stored = scalar_to_inner(&key).unwrap_or(InnerValue::Null);
            let mut left = Keys::default();
            for row in holding {
                self.budget
                    .charge(row.size)
                    .map_err(|e| self.rule.too_large(&e))?;
                left.extend(row.held.iter().map(|&number| old[number].clone()));
                self.changes.push(KeyChange {
                    table: child.clone(),
                    id: row.id,
                    path: path.clone(),
                    key: stored.clone(),
                });
            }
            // Only a top-level field can be referred to.
            if let [field] = path.segments() {
                let table = TableRef::with_repo(&parent.table.repo, &reference.child_table);
                self.follow(table, field.get(), left, key);
            }
        }
        Ok(())
    }
}

/// References to `parent` that act on an update of one of `set_fields`.
#[cfg(test)]
pub(crate) async fn discover_on_update_refs(
    resolver: &dyn BatchResolver,
    parent: &TableRef,
    set_fields: &shamir_collections::TFxSet<u64>,
) -> Result<Vec<ReverseFkEntry>, BatchError> {
    let rule = Rule {
        code: "fk_on_update",
        alias: "",
    };
    Ok(rule
        .references(resolver, parent)
        .await?
        .iter()
        .filter(|reference| {
            reference.on_update != FkAction::NoAction
                && set_fields.contains(&reference.parent_ref_field.get())
        })
        .cloned()
        .collect())
}

/// Whether no float of a `set` value is `NaN` or infinite.
fn is_finite(value: &DVal) -> bool {
    match value {
        DVal::Float(float) => float.is_finite(),
        DVal::Array(items) => items.iter().all(is_finite),
        DVal::Map(entries) => entries.values().all(is_finite),
        _ => true,
    }
}

/// The value of a literal scalar; `None` for a computed value or a container.
fn plain_value(value: &DVal) -> Option<QueryValue> {
    match value {
        DVal::Null => Some(QueryValue::Null),
        DVal::Bool(b) => Some(QueryValue::Bool(*b)),
        DVal::Int(i) => Some(QueryValue::Int(*i)),
        DVal::Uint(u) => Some(QueryValue::Big(BigInt::from(*u))),
        DVal::Float(f) => Some(QueryValue::F64(*f)),
        DVal::String(s) => Some(QueryValue::Str(s.clone())),
        DVal::Binary(b) => Some(QueryValue::Bin(b.clone())),
        _ => None,
    }
}
