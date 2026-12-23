//! The subscription event (`FilterValue::Reactive`) in a delivered batch or
//! call: found anywhere in an entry, or replaced by the event's values.

use serde_bytes::ByteBuf;

use crate::batch::{BatchOp, QueryEntry, SubBatchOp};
use crate::call::CallOp;
use crate::filter::{Filter, FilterValue, FnCall};
use crate::read::filter::filter_value::ReactiveEventField;
use crate::read::{Pagination, ReadQuery, SelectItem};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::DVal;

use super::field_usage::FieldUsage;

/// The event behind one delivery, as `SUBSCRIPTIONS.md` spells its members.
#[derive(Debug, Clone, Copy)]
pub struct EventValues<'a> {
    pub table: &'a str,
    /// `"put"` or `"delete"`.
    pub op: &'a str,
    /// Hex of the raw record key.
    pub key: &'a str,
    pub commit_version: i64,
}

impl EventValues<'_> {
    fn value(&self, field: ReactiveEventField) -> FilterValue {
        match field {
            ReactiveEventField::Table => FilterValue::String(self.table.to_string()),
            ReactiveEventField::Op => FilterValue::String(self.op.to_string()),
            ReactiveEventField::Key => FilterValue::String(self.key.to_string()),
            ReactiveEventField::CommitVersion => FilterValue::Int(self.commit_version),
        }
    }

    fn data(&self, field: ReactiveEventField) -> DVal {
        match field {
            ReactiveEventField::Table => DVal::String(self.table.to_string()),
            ReactiveEventField::Op => DVal::String(self.op.to_string()),
            ReactiveEventField::Key => DVal::String(self.key.to_string()),
            ReactiveEventField::CommitVersion => DVal::Int(self.commit_version),
        }
    }
}

/// Only a record with a msgpack ext byte can carry an executable.
fn may_carry_operand(record: &[u8]) -> bool {
    record
        .iter()
        .any(|byte| matches!(byte, 0xc7..=0xc9 | 0xd4..=0xd8))
}

/// Whether the entry's own surfaces read the event. Nested bodies are
/// entries of their own; a subscription's `deliver` is where the event lives.
/// Insert records are encoded: whoever decodes them asks [`data_reads_event`].
pub fn reads_event(entry: &QueryEntry) -> bool {
    let mut usage = FieldUsage::default();
    if let Some(when) = &entry.when {
        usage.filter(when);
    }
    match &entry.op {
        BatchOp::Read(query) => usage.read(query),
        BatchOp::Update(update) => {
            if let Some(filter) = &update.where_clause {
                usage.filter(filter);
            }
            usage.data(&update.set);
        }
        BatchOp::Set(set) => {
            usage.data(&set.key);
            usage.data(&set.value);
        }
        BatchOp::Delete(delete) => usage.filter(&delete.where_clause),
        BatchOp::Call(call) => call.params.iter().for_each(|value| usage.value(value)),
        BatchOp::Batch(sub) => sub.bind.values().for_each(|value| usage.value(value)),
        BatchOp::ForEach(for_each) => usage.value(&for_each.over),
        BatchOp::Subscribe(subscribe) => subscribe
            .subscribe
            .iter()
            .filter_map(|source| source.filter.as_ref())
            .for_each(|filter| usage.filter(filter)),
        BatchOp::SetTableSchema(op) => op
            .schema
            .iter()
            .filter_map(|rule| rule.constraints.default.as_ref())
            .for_each(|value| usage.value(value)),
        BatchOp::AddSchemaRule(op) => {
            if let Some(default) = &op.rule.constraints.default {
                usage.value(default);
            }
        }
        _ => {}
    }
    usage.reads_event()
}

/// Whether a decoded record or value reads the event.
pub fn data_reads_event(data: &DVal) -> bool {
    let mut usage = FieldUsage::default();
    usage.data(data);
    usage.reads_event()
}

/// Whether a filter compares with a value that exists only inside a running
/// batch or delivery: `$query`, `$param` or the event.
pub fn filter_reads_batch(filter: &Filter) -> bool {
    let mut usage = FieldUsage::default();
    usage.filter(filter);
    usage.reads_batch()
}

/// Give every event reference of a delivered sub-batch (`bind` and body, at
/// any depth) the value of `event`.
pub fn bind_event_sub_batch(sub: &mut SubBatchOp, event: &EventValues<'_>) -> Result<(), String> {
    for value in sub.bind.values_mut() {
        bind_value(value, event);
    }
    for entry in sub.batch.queries.values_mut() {
        bind_entry(entry, event)?;
    }
    Ok(())
}

/// Give every event reference of a delivered call's parameters its value.
pub fn bind_event_call(call: &mut CallOp, event: &EventValues<'_>) {
    for value in &mut call.params {
        bind_value(value, event);
    }
}

fn bind_entry(entry: &mut QueryEntry, event: &EventValues<'_>) -> Result<(), String> {
    if let Some(when) = &mut entry.when {
        bind_filter(when, event);
    }
    match &mut entry.op {
        BatchOp::Read(query) => bind_read(query, event),
        BatchOp::Insert(insert) => bind_records(&mut insert.records_idmsgpack, event)?,
        BatchOp::Update(update) => {
            if let Some(filter) = &mut update.where_clause {
                bind_filter(filter, event);
            }
            bind_data(&mut update.set, event);
        }
        BatchOp::Set(set) => {
            bind_data(&mut set.key, event);
            bind_data(&mut set.value, event);
        }
        BatchOp::Delete(delete) => bind_filter(&mut delete.where_clause, event),
        BatchOp::Call(call) => bind_event_call(call, event),
        BatchOp::Batch(sub) => bind_event_sub_batch(sub, event)?,
        BatchOp::ForEach(for_each) => {
            bind_value(&mut for_each.over, event);
            for entry in for_each.batch.queries.values_mut() {
                bind_entry(entry, event)?;
            }
        }
        BatchOp::SetTableSchema(op) => {
            for rule in &mut op.schema {
                if let Some(default) = &mut rule.constraints.default {
                    bind_value(default, event);
                }
            }
        }
        BatchOp::AddSchemaRule(op) => {
            if let Some(default) = &mut op.rule.constraints.default {
                bind_value(default, event);
            }
        }
        // A delivery refuses `subscribe`; no other op holds a value.
        _ => {}
    }
    Ok(())
}

fn bind_records(records: &mut [ByteBuf], event: &EventValues<'_>) -> Result<(), String> {
    for record in records {
        if !may_carry_operand(record) {
            continue;
        }
        // An undecodable record is refused by the insert itself.
        let Ok(mut data) = wire_decode::<DVal>(record.as_slice()) else {
            continue;
        };
        if !data_reads_event(&data) {
            continue;
        }
        bind_data(&mut data, event);
        let bytes = wire_encode(&data).map_err(|error| error.to_string())?;
        *record = ByteBuf::from(bytes);
    }
    Ok(())
}

fn bind_read(query: &mut ReadQuery, event: &EventValues<'_>) {
    for item in &mut query.select.items {
        match item {
            SelectItem::Aggregate { input, .. } => {
                if let Some(input) = input {
                    bind_value(input, event);
                }
            }
            SelectItem::AggregateFn { input, args, .. } => {
                if let Some(input) = input {
                    bind_value(input, event);
                }
                for arg in args {
                    bind_value(arg, event);
                }
            }
            SelectItem::Function { args, .. } => {
                for arg in args {
                    bind_value(arg, event);
                }
            }
            SelectItem::All
            | SelectItem::Field { .. }
            | SelectItem::CountAll { .. }
            | SelectItem::Expression { .. } => {}
        }
    }
    if let Some(filter) = &mut query.r#where {
        bind_filter(filter, event);
    }
    if let Some(having) = query.group_by.as_mut().and_then(|g| g.having.as_mut()) {
        bind_filter(having, event);
    }
    if let Pagination::After { key, .. } = &mut query.pagination {
        for part in key {
            bind_data(part, event);
        }
    }
}

// The wire decoder bounds the nesting of both trees below.
fn bind_filter(filter: &mut Filter, event: &EventValues<'_>) {
    match filter {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::Contains { value, .. }
        | Filter::FieldEq { value, .. } => bind_value(value, event),
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => {
            for value in values {
                bind_value(value, event);
            }
        }
        Filter::Between { from, to, .. } => {
            bind_value(from, event);
            bind_value(to, event);
        }
        Filter::ValueCompare { left, right, .. } => {
            bind_value(left, event);
            bind_value(right, event);
        }
        Filter::Computed {
            expr_args, value, ..
        } => {
            for arg in expr_args.iter_mut().flatten() {
                bind_value(arg, event);
            }
            bind_value(value, event);
        }
        Filter::And { filters } | Filter::Or { filters } => {
            for filter in filters {
                bind_filter(filter, event);
            }
        }
        Filter::Not { filter } => bind_filter(filter, event),
        Filter::Like { .. }
        | Filter::ILike { .. }
        | Filter::Regex { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. }
        | Filter::Fts { .. }
        | Filter::VectorSimilarity { .. } => {}
    }
}

fn bind_value(value: &mut FilterValue, event: &EventValues<'_>) {
    match value {
        FilterValue::Reactive { field } => {
            let field = *field;
            *value = event.value(field);
        }
        FilterValue::Array(items) => {
            for item in items {
                bind_value(item, event);
            }
        }
        FilterValue::FnCall { call } => match call {
            FnCall::Simple(_) => {}
            FnCall::Complex { args, .. } => {
                for arg in args {
                    bind_value(arg, event);
                }
            }
        },
        FilterValue::Expr { expr } => {
            for arg in &mut expr.args {
                bind_value(arg, event);
            }
        }
        FilterValue::Cond { cond } => {
            bind_filter(&mut cond.condition, event);
            bind_value(&mut cond.then, event);
            bind_value(&mut cond.or_else, event);
        }
        FilterValue::LiteralDocument { value } => bind_data(value, event),
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::Binary(_)
        | FilterValue::String(_)
        | FilterValue::FieldRef { .. }
        | FilterValue::QueryRef { .. }
        | FilterValue::Param { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Navigation { .. } => {}
    }
}

fn bind_data(data: &mut DVal, event: &EventValues<'_>) {
    match data {
        // A bare event operand becomes the literal itself.
        DVal::Executable(FilterValue::Reactive { field }) => {
            let field = *field;
            *data = event.data(field);
        }
        DVal::Executable(value) => bind_value(value, event),
        DVal::Array(items) => {
            for item in items {
                bind_data(item, event);
            }
        }
        DVal::Map(map) => {
            for item in map.values_mut() {
                bind_data(item, event);
            }
        }
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Uint(_)
        | DVal::Float(_)
        | DVal::Binary(_)
        | DVal::String(_)
        | DVal::ReflectiveKey { .. } => {}
    }
}
