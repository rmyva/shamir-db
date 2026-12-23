//! What a read refuses, and how a grouped ORDER BY addresses its rows: no
//! clause of a query is dropped in silence.

use std::collections::BTreeSet;

use shamir_collections::TFxMap;
use shamir_engine_query::query::filter::{check_having_filter, check_row_filter};
use shamir_engine_query::query::read::{exec, GroupBy, ReadQuery, Temporal};
use shamir_query_types::read::{FieldTarget, IdPath, SelectItem};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::{Interner, InternerKey};

use crate::read::dispatch::explain::{
    contains_vector_similarity, order_slot_keys, select_slot_keys,
};
use crate::read::planning::read_planner::encode_dval_for_sort;
use crate::read::vector::filtered_vector::snapshot_vector_query;

/// Refuses the clauses the read cannot honour. `Some` is the query to run
/// instead: its grouped ORDER BY paths name the columns of the grouped row.
pub(crate) fn check_read_shape(
    query: &ReadQuery,
    interner: &Interner,
    overlay: Option<&TFxMap<u64, String>>,
) -> DbResult<Option<ReadQuery>> {
    check_temporal(query)?;
    check_filters(query)?;
    check_keyset(query)?;
    check_order_slots(query, interner, overlay)?;
    grouped_order(query, interner, overlay)
}

fn refuse<T>(message: &str) -> DbResult<T> {
    Err(DbError::Validation(message.to_string()))
}

fn check_temporal(query: &ReadQuery) -> DbResult<()> {
    if query.temporal.is_latest() {
        return Ok(());
    }
    if query.explain {
        return refuse("explain is not supported with an AsOf or History read");
    }
    if query
        .r#where
        .as_ref()
        .is_some_and(contains_vector_similarity)
    {
        return refuse("vector similarity is not supported with an AsOf or History read");
    }
    match query.temporal {
        Temporal::AsOf { .. } if query.with_version => {
            refuse("with_version is not supported with an AsOf read: it reports no versions")
        }
        Temporal::History { .. } => {
            if query.pagination.keyset().is_some() {
                return refuse(
                    "Pagination::After (keyset pagination) is not supported with a History read",
                );
            }
            if query.order_by.is_some() {
                return refuse(
                    "ORDER BY is not supported with a History read: it orders by version \
                     (the History `order`)",
                );
            }
            if query.group_by.is_some()
                || query.select.distinct
                || exec::has_aggregates(&query.select)
            {
                return refuse(
                    "GROUP BY, HAVING, aggregates and DISTINCT are not supported with a \
                     History read",
                );
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Every clause tested against a row has a row form. A vector conjunct is the
/// one predicate answered without it, by the vector paths.
fn check_filters(query: &ReadQuery) -> DbResult<()> {
    if let Some(filter) = &query.r#where {
        let row_part = match snapshot_vector_query(filter) {
            Some(vector) => vector.residual.as_ref().map(check_row_filter),
            None => Some(check_row_filter(filter)),
        };
        row_part.transpose().map_err(DbError::Validation)?;
    }
    if let Some(having) = query.group_by.as_ref().and_then(|g| g.having.as_ref()) {
        check_having_filter(having).map_err(DbError::Validation)?;
    }
    Ok(())
}

/// A non-empty keyset key must have a row order to continue.
fn check_keyset(query: &ReadQuery) -> DbResult<()> {
    let Some((key, _)) = query.pagination.keyset() else {
        return Ok(());
    };
    if key.is_empty() {
        return Ok(());
    }
    if query
        .order_by
        .as_ref()
        .is_none_or(|order| order.items.len() != key.len())
    {
        return refuse(
            "Pagination::After (keyset pagination) needs ORDER BY with one item per key value",
        );
    }
    if query.group_by.is_some() || query.select.distinct || exec::has_aggregates(&query.select) {
        return refuse(
            "Pagination::After (keyset pagination) is not supported with GROUP BY, aggregates \
             or DISTINCT",
        );
    }
    if key
        .iter()
        .any(|value| encode_dval_for_sort(value).is_none())
    {
        return refuse(
            "Pagination::After (keyset pagination) takes indexable scalar key values only",
        );
    }
    Ok(())
}

/// An `Output` item sorts by the label of its slot, so the slot must exist and
/// no other may share the label.
fn check_order_slots(
    query: &ReadQuery,
    interner: &Interner,
    overlay: Option<&TFxMap<u64, String>>,
) -> DbResult<()> {
    let Some(order_by) = &query.order_by else {
        return Ok(());
    };
    let mut slots = order_by
        .items
        .iter()
        .filter_map(|item| match item.field {
            FieldTarget::Output(slot) => Some(slot),
            _ => None,
        })
        .peekable();
    if slots.peek().is_none() {
        return Ok(());
    }
    let keys = order_slot_keys(query, interner, overlay)?;
    if let Some(slot) = slots.find(|slot| !keys.contains_key(&slot.0)) {
        return Err(DbError::Validation(format!(
            "ORDER BY output slot {} names no selected output",
            slot.0
        )));
    }
    let labels: BTreeSet<&str> = keys.values().map(String::as_str).collect();
    if labels.len() != keys.len() {
        return refuse(
            "ORDER BY an output slot is not supported when two outputs share a label; \
             use distinct names",
        );
    }
    Ok(())
}

/// A grouped row holds a grouping or selected field under its last segment.
fn grouped_order(
    query: &ReadQuery,
    interner: &Interner,
    overlay: Option<&TFxMap<u64, String>>,
) -> DbResult<Option<ReadQuery>> {
    let (Some(group_by), Some(order_by)) = (&query.group_by, &query.order_by) else {
        return Ok(None);
    };
    let mut items = order_by.items.clone();
    let mut changed = false;
    for item in &mut items {
        match &item.field {
            FieldTarget::Output(_) => {}
            FieldTarget::RecordIdentity => {
                return refuse("ORDER BY _id is not supported with GROUP BY: a group has no id");
            }
            FieldTarget::Source(path) => {
                if let Some(column) = grouped_column(query, group_by, path, interner, overlay)? {
                    item.field = FieldTarget::Source(column);
                    changed = true;
                }
            }
        }
    }
    if !changed {
        return Ok(None);
    }
    let mut rewritten = query.clone();
    if let Some(order_by) = &mut rewritten.order_by {
        order_by.items = items;
    }
    Ok(Some(rewritten))
}

/// The path of `path` within the grouped row, `None` when it already is one.
fn grouped_column(
    query: &ReadQuery,
    group_by: &GroupBy,
    path: &IdPath,
    interner: &Interner,
    overlay: Option<&TFxMap<u64, String>>,
) -> DbResult<Option<IdPath>> {
    let segments = path.segments();
    let selected = query.select.items.iter().filter_map(|item| match item {
        SelectItem::Field {
            path: FieldTarget::Source(path),
            ..
        } => Some(path),
        _ => None,
    });
    let columns: Vec<&IdPath> = group_by.fields.iter().chain(selected).collect();
    // At or below a grouping or selected field.
    if let Some(holder) = columns
        .iter()
        .filter(|column| segments.starts_with(column.segments()))
        .max_by_key(|column| column.segments().len())
    {
        let skip = holder.segments().len() - 1;
        return Ok((skip > 0)
            .then(|| IdPath::new(segments[skip..].to_vec()))
            .flatten());
    }
    // A column named by its label.
    if let [only] = segments {
        if columns
            .iter()
            .any(|column| column.segments().last() == Some(only))
        {
            return Ok(None);
        }
        let id = only.get();
        let spelling = if id >= shamir_tx::OVERLAY_ID_BASE {
            overlay.and_then(|overlay| overlay.get(&id).cloned())
        } else {
            interner
                .get_str(&InternerKey::new(id))
                .map(|spelling| spelling.to_string())
        };
        let labels = select_slot_keys(&query.select, interner, overlay)?;
        if spelling.is_some_and(|spelling| labels.values().any(|label| *label == spelling)) {
            return Ok(None);
        }
    }
    refuse(
        "ORDER BY in a grouped query must name a grouping field, a selected field or a \
         selected output",
    )
}
