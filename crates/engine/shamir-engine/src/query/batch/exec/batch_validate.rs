use crate::query::batch::authorized::table_unavailable;
use crate::query::batch::executor_traits::BatchResolver;
use crate::query::batch::{BatchError, BatchOp, QueryEntry};
use crate::query::filter::FilterValue;
use crate::query::filter::PatternBudget;
use shamir_collections::{TFxSet, TMap};
use shamir_query_types::batch::{
    data_reads_event, reads_event, BatchLimits, BatchTreeVisitor, LimitKind,
};
use shamir_query_types::filter::Filter;
use shamir_query_types::read::{OpSlot, ReadQuery, SelectExpr, SelectItem};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;

/// Validate that all referenced tables exist before execution.
///
/// Fails fast with a clear error if any table is not found, rather than
/// discovering it mid-execution after some operations have already run.
///
/// Tables/repos that are **created** by this same batch are exempted:
/// the DDL will materialise them before the DML runs (enforced by
/// `after` ordering edges).
///
/// A missing table on a READ (`BatchOp::Read`) answers the layer's ONE
/// table refusal — [`table_unavailable`], the same `unknown_table` code and
/// fixed `"table is unavailable"` text `Authorized::authorize` returns for
/// a table-Read ACL denial — so a read refusal never tells the caller
/// whether the table exists.
///
/// A missing PARENT (repository) is a different failure: it keeps the
/// pre-parity `code: None` shape (the table-echoing diagnostic), so an
/// absent repository never impersonates an absent table. Table-vs-parent is
/// decided from the CATALOGUE — the parent probe `resolve_repo` — never by
/// parsing the resolver's error text. Every non-read op is untouched
/// (`code: None`, message unchanged).
pub(in crate::query::batch) async fn validate_tables(
    queries: &TMap<OpSlot, QueryEntry>,
    resolver: &dyn BatchResolver,
    limits: &BatchLimits,
    root_limits: &BatchLimits,
) -> Result<(), BatchError> {
    if limits == root_limits {
        validate_pagination(queries, limits)?;
    } else {
        validate_pagination_with_root(queries, limits, root_limits)?;
    }
    // Phase 1: collect tables/repos being created in this batch so we
    // can skip the existence check for them.
    let (created_tables, created_repos) = tables_created_in_batch(queries);

    // Phase 2: validate remaining table refs.
    let mut seen = shamir_types::types::common::new_set::<String>();
    for (alias, entry) in queries {
        if let Some(table_ref) = entry.op.table_ref() {
            let key = format!("{}/{}", table_ref.repo, table_ref.table);

            // Skip if this table is created by the batch itself.
            if created_tables.contains(&key) || created_repos.contains(&table_ref.repo) {
                continue;
            }

            if seen.insert(key) {
                let is_read = matches!(&entry.op, BatchOp::Read(_));
                let error = match resolver.resolve(table_ref).await {
                    Ok(table) => {
                        if !resolver.name_still_authorized(table_ref, &table) {
                            resolver.authorize_moved_name(table_ref, &table).await?;
                        }
                        continue;
                    }
                    Err(error) => error,
                };
                // A READ whose table is genuinely absent takes the shared
                // refusal; a missing parent repository keeps the pre-parity
                // shape. `resolve_repo` is the catalogue probe that tells
                // the two apart without reading the error text.
                if is_read
                    && matches!(&error, DbError::NotFound(_))
                    && resolver.resolve_repo(&table_ref.repo).await.is_ok()
                {
                    return Err(table_unavailable());
                }
                return Err(BatchError::QueryError {
                    alias: alias.0.to_string(),
                    message: format!(
                        "Table '{}' in repo '{}' not found: {}",
                        table_ref.table, table_ref.repo, error
                    ),
                    code: None,
                });
            }
        }
    }
    Ok(())
}

pub(in crate::query::batch) fn validate_pagination(
    queries: &TMap<OpSlot, QueryEntry>,
    limits: &BatchLimits,
) -> Result<(), BatchError> {
    validate_pagination_with_root(queries, limits, limits)
}

fn validate_pagination_with_root(
    queries: &TMap<OpSlot, QueryEntry>,
    limits: &BatchLimits,
    root_limits: &BatchLimits,
) -> Result<(), BatchError> {
    let mut stack = vec![(queries.values(), limits.clone())];
    while let Some((entries, limits)) = stack.last_mut() {
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        match &entry.op {
            BatchOp::Read(query) => {
                let (offset, limit) = query.pagination.try_resolve()?;
                if offset > limits.max_offset {
                    return Err(BatchError::LimitExceeded {
                        kind: LimitKind::Offset,
                        actual: offset,
                        max: limits.max_offset,
                    });
                }
                if let Some(limit) = limit {
                    if limit > limits.max_page_size {
                        return Err(BatchError::LimitExceeded {
                            kind: LimitKind::PageSize,
                            actual: limit,
                            max: limits.max_page_size,
                        });
                    }
                }
            }
            BatchOp::Batch(sub) => stack.push((
                sub.batch.queries.values(),
                sub.batch.limits.clamped_to(root_limits),
            )),
            BatchOp::ForEach(loop_op) => stack.push((
                loop_op.batch.queries.values(),
                loop_op.batch.limits.clamped_to(root_limits),
            )),
            _ => {}
        }
    }
    Ok(())
}

/// Scan batch entries and return:
///  - `created_tables`: set of `"repo/table"` keys for `CreateTable` ops.
///  - `created_repos`: set of repo names for `CreateRepo` ops (any table
///    inside that repo is implicitly "being created").
pub(in crate::query::batch) fn tables_created_in_batch(
    queries: &TMap<OpSlot, QueryEntry>,
) -> (TFxSet<String>, TFxSet<String>) {
    let mut created_tables = TFxSet::default();
    let mut created_repos = TFxSet::default();

    for entry in queries.values() {
        match &entry.op {
            BatchOp::CreateTable(ct) => {
                let key = format!("{}/{}", ct.repo, ct.create_table);
                created_tables.insert(key);
            }
            BatchOp::CreateRepo(cr) => {
                created_repos.insert(cr.create_repo.clone());
            }
            _ => {}
        }
    }

    (created_tables, created_repos)
}

pub(in crate::query::batch) fn validate_abort_on_skip_scope(
    queries: &TMap<OpSlot, QueryEntry>,
) -> Result<(), BatchError> {
    for visit in BatchTreeVisitor::new(queries) {
        if visit.entry.abort_on_skip {
            return Err(BatchError::query_coded(
                visit.op.0.to_string(),
                "validation",
                "abort_on_skip requires a single-call transactional batch",
            ));
        }
    }
    Ok(())
}

/// Validate every executable filter/value/select-expression surface in all
/// nested batch and foreach bodies in one iterative batch-tree walk.
pub(in crate::query::batch) fn validate_executable_guards(
    queries: &TMap<OpSlot, QueryEntry>,
) -> Result<(), BatchError> {
    let mut patterns = PatternBudget::default();
    for visit in BatchTreeVisitor::new(queries) {
        let alias = visit.op.0.to_string();
        validate_entry_surfaces(visit.entry, &alias, &mut patterns)?;
    }
    Ok(())
}

fn validate_entry_surfaces(
    entry: &QueryEntry,
    alias: &str,
    budget: &mut PatternBudget,
) -> Result<(), BatchError> {
    let mut filters: Vec<&Filter> = entry.when.iter().collect();
    let mut values: Vec<&FilterValue> = Vec::new();
    let mut expressions: Vec<&SelectExpr> = Vec::new();
    match &entry.op {
        BatchOp::Read(read) => {
            collect_read_surfaces(read, &mut filters, &mut values, &mut expressions)
        }
        BatchOp::Delete(delete) => filters.push(&delete.where_clause),
        BatchOp::Update(update) => filters.extend(update.where_clause.iter()),
        BatchOp::Batch(sub) => values.extend(sub.bind.values()),
        BatchOp::ForEach(for_each) => values.push(&for_each.over),
        BatchOp::Call(call) => values.extend(&call.params),
        BatchOp::Subscribe(subscribe) => {
            filters.extend(
                subscribe
                    .subscribe
                    .iter()
                    .filter_map(|source| source.filter.as_ref()),
            );
        }
        BatchOp::SetTableSchema(op) => {
            values.extend(
                op.schema
                    .iter()
                    .filter_map(|rule| rule.constraints.default.as_ref()),
            );
        }
        BatchOp::AddSchemaRule(op) => {
            if let Some(default) = &op.rule.constraints.default {
                values.push(default);
            }
        }
        _ => {}
    }
    for filter in filters {
        validate_filter_surface(alias, filter, budget)?;
    }
    for value in values {
        validate_value_surface(alias, value, budget)?;
        map_row_form_result(alias, crate::query::filter::check_value_row_forms(value))?;
    }
    validate_row_forms(entry, alias)?;
    validate_write_values(entry, alias)?;
    for expression in expressions {
        let depth = shamir_query_types::filter::check_select_expr_depth(expression);
        map_depth_result(alias, depth)?;
        let patterns = crate::query::filter::check_select_expr_patterns(expression, budget);
        map_guard_result(alias, patterns)?;
    }
    refuse_event(entry, alias)
}

/// A delivery replaces its event references before the batch runs, so one
/// that is still here has no value.
fn refuse_event(entry: &QueryEntry, alias: &str) -> Result<(), BatchError> {
    if reads_event(entry) {
        return Err(event_refusal(alias));
    }
    Ok(())
}

fn event_refusal(alias: &str) -> BatchError {
    BatchError::query_coded(
        alias,
        "validation",
        "the event of a subscription has a value only inside its batch or call delivery",
    )
}

/// Refuses, before anything is read or written, a filter no row can answer.
/// A read's WHERE is the table's to judge: a vector index may answer it.
fn validate_row_forms(entry: &QueryEntry, alias: &str) -> Result<(), BatchError> {
    let mut rows: Vec<&Filter> = entry.when.iter().collect();
    match &entry.op {
        BatchOp::Delete(delete) => rows.push(&delete.where_clause),
        BatchOp::Update(update) => rows.extend(update.where_clause.iter()),
        BatchOp::Subscribe(subscribe) => rows.extend(
            subscribe
                .subscribe
                .iter()
                .filter_map(|source| source.filter.as_ref()),
        ),
        BatchOp::Read(read) => {
            if let Some(having) = read.group_by.as_ref().and_then(|g| g.having.as_ref()) {
                map_row_form_result(alias, crate::query::filter::check_having_filter(having))?;
            }
        }
        _ => {}
    }
    rows.into_iter().try_for_each(|filter| {
        map_row_form_result(alias, crate::query::filter::check_row_filter(filter))
    })
}

/// The values a write stores, and those a loop, sub-batch or call passes on:
/// no row is read for them, so one that depends on a row is refused.
fn validate_write_values(entry: &QueryEntry, alias: &str) -> Result<(), BatchError> {
    match &entry.op {
        BatchOp::Update(update) => check_write_value(alias, &update.set),
        BatchOp::Set(set) => {
            check_write_value(alias, &set.key)?;
            check_write_value(alias, &set.value)
        }
        BatchOp::Insert(insert) => insert
            .records_idmsgpack
            .iter()
            // Only a record with a msgpack ext byte can carry an executable.
            .filter(|record| {
                record
                    .iter()
                    .any(|byte| matches!(byte, 0xc7..=0xc9 | 0xd4..=0xd8))
            })
            // An undecodable record is refused by the insert itself.
            .filter_map(|record| wire_decode::<DVal>(record.as_slice()).ok())
            .try_for_each(|record| {
                if data_reads_event(&record) {
                    return Err(event_refusal(alias));
                }
                check_write_value(alias, &record)
            }),
        BatchOp::Batch(sub) => sub
            .bind
            .values()
            .try_for_each(|value| check_rowless(alias, value, true)),
        BatchOp::ForEach(for_each) => check_rowless(alias, &for_each.over, true),
        // A call parameter has no document either: a `$ref` there was null.
        BatchOp::Call(call) => call
            .params
            .iter()
            .try_for_each(|value| check_rowless(alias, value, false)),
        _ => Ok(()),
    }
}

fn check_write_value(alias: &str, value: &DVal) -> Result<(), BatchError> {
    match value {
        DVal::Executable(value) => check_rowless(alias, value, true),
        DVal::Map(map) => map
            .values()
            .try_for_each(|child| check_write_value(alias, child)),
        DVal::Array(items) => items
            .iter()
            .try_for_each(|child| check_write_value(alias, child)),
        _ => Ok(()),
    }
}

fn check_rowless(alias: &str, value: &FilterValue, field_refs: bool) -> Result<(), BatchError> {
    map_row_form_result(
        alias,
        crate::query::filter::check_rowless_value(value, field_refs),
    )
}

fn map_row_form_result(alias: &str, result: Result<(), String>) -> Result<(), BatchError> {
    result.map_err(|message| BatchError::query_coded(alias, "validation", message))
}

fn collect_read_surfaces<'a>(
    read: &'a ReadQuery,
    filters: &mut Vec<&'a Filter>,
    values: &mut Vec<&'a FilterValue>,
    expressions: &mut Vec<&'a SelectExpr>,
) {
    filters.extend(read.r#where.iter());
    if let Some(group) = &read.group_by {
        filters.extend(group.having.iter());
    }
    for item in &read.select.items {
        match item {
            SelectItem::Aggregate { input, .. } => values.extend(input.iter()),
            SelectItem::AggregateFn { input, args, .. } => {
                values.extend(input.iter());
                values.extend(args);
            }
            SelectItem::Function { args, .. } => values.extend(args),
            SelectItem::Expression { expr, .. } => expressions.push(expr),
            SelectItem::All | SelectItem::Field { .. } | SelectItem::CountAll { .. } => {}
        }
    }
}

fn validate_filter_surface(
    alias: &str,
    filter: &Filter,
    budget: &mut PatternBudget,
) -> Result<(), BatchError> {
    map_depth_result(
        alias,
        shamir_query_types::filter::check_filter_depth(filter),
    )?;
    map_guard_result(
        alias,
        crate::query::filter::check_filter_patterns_within(filter, budget),
    )
}

fn validate_value_surface(
    alias: &str,
    value: &FilterValue,
    budget: &mut PatternBudget,
) -> Result<(), BatchError> {
    map_depth_result(
        alias,
        shamir_query_types::filter::check_filter_value_depth(value),
    )?;
    map_guard_result(
        alias,
        crate::query::filter::check_filter_value_patterns(value, budget),
    )
}

fn map_depth_result(alias: &str, result: Result<(), String>) -> Result<(), BatchError> {
    result.map_err(|message| BatchError::query_coded(alias, "nesting_too_deep", message))
}

fn map_guard_result(alias: &str, result: Result<(), String>) -> Result<(), BatchError> {
    result.map_err(|message| BatchError::QueryError {
        alias: alias.to_string(),
        message,
        code: None,
    })
}
