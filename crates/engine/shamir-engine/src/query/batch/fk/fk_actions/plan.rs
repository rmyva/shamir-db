use bytes::Bytes;

use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchError;
use shamir_query_types::read::IdPath;
use shamir_query_types::TableRef;
use shamir_tx::TxContext;
use shamir_types::core::own_frame::on_heap;
use shamir_types::types::record_id::RecordId;

use crate::query::batch::fk::child_rows::{keys_of, require_nullable, Probe, Rule};
use crate::query::batch::fk::fk_restrict::check_references;
use crate::query::batch::BatchResolver;
use crate::repo::fk_reverse_cache::ReverseFkEntry;
use crate::table::TableManager;
use shamir_engine_table::RowBudget;

/// Deepest chain of cascades. Real ones have two or three levels.
pub(crate) const CASCADE_DEPTH_LIMIT: usize = 32;

/// A change of one child row.
pub(super) enum Mutation {
    Delete {
        table: TableManager,
        id: RecordId,
    },
    SetNull {
        table: TableManager,
        id: RecordId,
        path: IdPath,
    },
}

/// Every change of child rows a delete brings, in the order of application.
pub(crate) struct CascadePlan {
    pub(super) mutations: Vec<Mutation>,
}

/// Plan what the delete of `rows` of `parent` does to child rows.
///
/// `RESTRICT` references to `rows` themselves are the business of
/// `check_fk_restrict`; those to rows deleted by the cascade are checked here.
pub(crate) async fn plan_cascade(
    resolver: &dyn BatchResolver,
    parent: &TableRef,
    rows: &[(RecordId, Bytes)],
    alias: &str,
    tx: &TxContext,
) -> Result<CascadePlan, BatchError> {
    let rule = Rule {
        code: "fk_actions",
        alias,
    };
    let mut planner = Planner {
        resolver,
        rule,
        tx,
        mutations: Vec::new(),
        on_path: Vec::new(),
        deleted: Default::default(),
        nulled: Default::default(),
        budget: RowBudget::of(tx),
    };
    // The rows of the command are held all the while.
    for (_, bytes) in rows {
        planner
            .budget
            .charge(bytes.len())
            .map_err(|e| rule.too_large(&e))?;
    }
    let references = rule.references(resolver, parent).await?;
    on_heap(|| planner.level(parent, &references, rows, 0)).await?;
    Ok(CascadePlan {
        mutations: planner.mutations,
    })
}

struct Planner<'a> {
    resolver: &'a dyn BatchResolver,
    rule: Rule<'a>,
    tx: &'a TxContext,
    mutations: Vec<Mutation>,
    /// Tables between the command and the current level. One table may be
    /// reached twice by different ways, but not by a way through itself.
    on_path: Vec<String>,
    /// Rows already planned: two ways may lead to one row.
    deleted: shamir_collections::TFxSet<(String, RecordId)>,
    nulled: shamir_collections::TFxSet<(String, RecordId, IdPath)>,
    /// Bytes of the rows the command and its actions change.
    budget: RowBudget,
}

impl Planner<'_> {
    /// Plan the children of `rows`, which go from `parent`.
    async fn level(
        &mut self,
        parent: &TableRef,
        references: &[ReverseFkEntry],
        rows: &[(RecordId, Bytes)],
        depth: usize,
    ) -> Result<(), BatchError> {
        let acting: Vec<&ReverseFkEntry> = references
            .iter()
            .filter(|reference| match reference.on_delete {
                // A table that cascades into itself is refused when the key is
                // declared; an older one is left alone.
                FkAction::Cascade => reference.child_table != parent.table,
                FkAction::SetNull => true,
                FkAction::Restrict | FkAction::NoAction => false,
            })
            .collect();
        if acting.is_empty() || rows.is_empty() {
            return Ok(());
        }
        let level = if depth == 0 { "child" } else { "grandchild" };
        let fields: Vec<u64> = acting
            .iter()
            .map(|reference| reference.parent_ref_field.get())
            .collect();
        let keys = keys_of(rows, &fields).map_err(|e| {
            self.rule
                .error(&format!("{level} ref_field decode failed"), &e)
        })?;

        self.on_path.push(parent.table.clone());
        let mut by_child: shamir_collections::TFxMap<&str, Vec<&ReverseFkEntry>> =
            Default::default();
        for reference in acting {
            by_child
                .entry(reference.child_table.as_str())
                .or_default()
                .push(reference);
        }
        for (child_name, references) in by_child {
            let probes: Vec<(&ReverseFkEntry, Probe<'_>)> = references
                .into_iter()
                .filter_map(|reference| {
                    let keys = keys.get(&reference.parent_ref_field.get())?;
                    Some(keys.iter().map(move |key| {
                        let path = &reference.child_field;
                        (reference, Probe { path, key })
                    }))
                })
                .flatten()
                .collect();
            if !probes.is_empty() {
                self.children(parent, child_name, &probes, level, depth)
                    .await?;
            }
        }
        self.on_path.pop();
        Ok(())
    }

    /// Plan the rows of one child table that hold one of `probes`.
    async fn children(
        &mut self,
        parent: &TableRef,
        child_name: &str,
        probes: &[(&ReverseFkEntry, Probe<'_>)],
        level: &str,
        depth: usize,
    ) -> Result<(), BatchError> {
        let child = self
            .rule
            .child_table(self.resolver, &parent.repo, child_name)
            .await?;
        let looked_for: Vec<Probe<'_>> = probes.iter().map(|(_, probe)| *probe).collect();
        let holding = self
            .rule
            .rows_holding(&child, &looked_for, false, level, self.tx)
            .await?;

        let mut deleted = Vec::new();
        let mut nulled = Vec::new();
        for row in holding {
            self.budget
                .charge(row.size)
                .map_err(|e| self.rule.too_large(&e))?;
            let held = || row.held.iter().map(|&number| probes[number].0);
            // A deleted row has no keys left to empty.
            if held().any(|reference| reference.on_delete == FkAction::Cascade) {
                if self.deleted.insert((child_name.to_string(), row.id)) {
                    self.mutations.push(Mutation::Delete {
                        table: child.clone(),
                        id: row.id,
                    });
                    deleted.push(row.id);
                }
            } else {
                nulled.extend(held().map(|reference| (row.id, &reference.child_field)));
            }
        }
        for (id, path) in nulled {
            require_nullable(self.rule.alias, &child, path).await?;
            let planned = self.deleted.contains(&(child_name.to_string(), id))
                || !self
                    .nulled
                    .insert((child_name.to_string(), id, path.clone()));
            if !planned {
                self.mutations.push(Mutation::SetNull {
                    table: child.clone(),
                    id,
                    path: path.clone(),
                });
            }
        }
        if !deleted.is_empty() {
            let next = TableRef::with_repo(&parent.repo, child_name);
            on_heap(|| self.deeper(&next, &child, &deleted, depth + 1)).await?;
        }
        Ok(())
    }

    /// The rows `ids` of `table` go by the cascade: they are parents now.
    async fn deeper(
        &mut self,
        table_ref: &TableRef,
        table: &TableManager,
        ids: &[RecordId],
        depth: usize,
    ) -> Result<(), BatchError> {
        if depth >= CASCADE_DEPTH_LIMIT {
            return Err(self.cycle(format!(
                "cascade recursion exceeded depth limit ({CASCADE_DEPTH_LIMIT}); \
                 possible FK cycle"
            )));
        }
        if self.on_path.contains(&table_ref.table) {
            return Err(self.cycle(format!(
                "cascade cycle detected at table '{}'; possible FK cycle",
                table_ref.table
            )));
        }
        let references = self.rule.references(self.resolver, table_ref).await?;
        if references
            .iter()
            .all(|reference| reference.on_delete == FkAction::NoAction)
        {
            return Ok(());
        }
        let mut rows = Vec::with_capacity(ids.len());
        for &id in ids {
            let bytes = table
                .read_one_tx_bytes(id, Some(self.tx))
                .await
                .map_err(|e| {
                    self.rule
                        .error("grandchild ref_field collection re-read failed", &e)
                })?;
            rows.extend(bytes.map(|bytes| (id, bytes)));
        }
        check_references(
            self.resolver,
            table_ref,
            &references,
            &rows,
            self.rule.alias,
            self.tx,
        )
        .await?;
        self.level(table_ref, &references, &rows, depth).await
    }

    fn cycle(&self, message: String) -> BatchError {
        BatchError::query_coded(self.rule.alias, "fk_cascade_depth", message)
    }
}
