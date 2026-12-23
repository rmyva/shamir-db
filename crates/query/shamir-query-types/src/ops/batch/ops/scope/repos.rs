//! The repositories of a request: addressed, sent field ids of, and read.

use shamir_collections::{TFxSet, TMap};

use super::field_usage::FieldUsage;
use crate::admin::CreateTableOp;
use crate::batch::{BatchOp, QueryEntry, SubBatchOp};
use crate::read::OpSlot;
use crate::subscribe::deliver_mode::DeliverMode;
use crate::wire::codec::wire_decode;
use crate::write::DVal;

/// Repositories any operation of `queries` (nested bodies included) addresses.
pub fn addressed_repos(queries: &TMap<OpSlot, QueryEntry>) -> TFxSet<&str> {
    let mut out = TFxSet::default();
    addressed_by(queries, &mut out);
    out
}

fn addressed_by<'a>(queries: &'a TMap<OpSlot, QueryEntry>, out: &mut TFxSet<&'a str>) {
    for entry in queries.values() {
        addressed(&entry.op, out);
    }
}

fn addressed<'a>(op: &'a BatchOp, out: &mut TFxSet<&'a str>) {
    if let Some(table) = op.table_ref() {
        out.insert(table.repo.as_str());
    }
    match op {
        BatchOp::CreateIndex(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::CreateTable(op) if has_rules(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::SetTableSchema(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::AddSchemaRule(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::RemoveSchemaRule(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::Call(call) => {
            out.insert(call.repo.as_str());
        }
        BatchOp::Batch(sub) => addressed_by(&sub.batch.queries, out),
        BatchOp::ForEach(for_each) => addressed_by(&for_each.batch.queries, out),
        BatchOp::Subscribe(subscribe) => {
            for source in &subscribe.subscribe {
                out.insert(source.table.repo.as_str());
            }
            match &subscribe.deliver {
                DeliverMode::Batch(SubBatchOp { batch, .. }) => addressed_by(&batch.queries, out),
                DeliverMode::Call(call) => {
                    out.insert(call.repo.as_str());
                }
                DeliverMode::Records | DeliverMode::Keys => {}
            }
        }
        _ => {}
    }
}

/// Whether a new table comes with schema rules, whose paths are field ids.
fn has_rules(op: &CreateTableOp) -> bool {
    op.schema.as_ref().is_some_and(|rules| !rules.is_empty())
}

/// Repositories whose field ids the request sends.
pub fn field_id_repos(root: &TMap<OpSlot, QueryEntry>) -> TFxSet<&str> {
    let mut bearing = TFxSet::default();
    let mut bodies = vec![root];
    while let Some(queries) = bodies.pop() {
        for entry in queries.values() {
            field_ids_of(queries, entry, &mut bearing, &mut bodies);
        }
    }
    bearing
}

/// The first top-level operation that sends field ids of `repo`, itself or
/// from a body it carries.
pub fn field_id_op(root: &TMap<OpSlot, QueryEntry>, repo: &str) -> Option<OpSlot> {
    root.iter().find_map(|(slot, entry)| {
        let mut bearing = TFxSet::default();
        let mut bodies = Vec::new();
        field_ids_of(root, entry, &mut bearing, &mut bodies);
        while let Some(queries) = bodies.pop() {
            for entry in queries.values() {
                field_ids_of(queries, entry, &mut bearing, &mut bodies);
            }
        }
        bearing.contains(repo).then_some(*slot)
    })
}

/// Add the repositories `entry` of `queries` sends field ids of; the bodies it
/// carries go to `bodies`.
fn field_ids_of<'a>(
    queries: &'a TMap<OpSlot, QueryEntry>,
    entry: &'a QueryEntry,
    bearing: &mut TFxSet<&'a str>,
    bodies: &mut Vec<&'a TMap<OpSlot, QueryEntry>>,
) {
    let mut usage = FieldUsage::default();
    if let Some(when) = &entry.when {
        usage.filter(when);
    }
    // Producers referenced from owned (decoded) insert records.
    let mut record_producers = Vec::new();
    match &entry.op {
        BatchOp::Read(query) => usage.read(query),
        // Writes address fields by id even when a row is empty.
        BatchOp::Insert(insert) => {
            usage.own_fields();
            for record in &insert.records_idmsgpack {
                if let Ok(row) = wire_decode::<DVal>(record.as_slice()) {
                    let mut nested = FieldUsage::default();
                    nested.data(&row);
                    record_producers.extend(nested.finish().1);
                }
            }
        }
        BatchOp::Update(update) => {
            usage.own_fields();
            if let Some(filter) = &update.where_clause {
                usage.filter(filter);
            }
            usage.data(&update.set);
        }
        BatchOp::Set(set) => {
            usage.own_fields();
            usage.data(&set.key);
            usage.data(&set.value);
        }
        BatchOp::Delete(delete) => {
            usage.own_fields();
            usage.filter(&delete.where_clause);
        }
        BatchOp::CreateIndex(op) if !op.fields.is_empty() || !op.include.is_empty() => {
            usage.own_fields();
        }
        BatchOp::CreateTable(op) if has_rules(op) => usage.own_fields(),
        BatchOp::SetTableSchema(op) if !op.schema.is_empty() => usage.own_fields(),
        BatchOp::AddSchemaRule(_) | BatchOp::RemoveSchemaRule(_) => usage.own_fields(),
        BatchOp::Call(call) => {
            for param in &call.params {
                usage.value(param);
            }
        }
        BatchOp::Batch(sub) => {
            for value in sub.bind.values() {
                usage.value(value);
            }
            bodies.push(&sub.batch.queries);
        }
        BatchOp::ForEach(for_each) => {
            usage.value(&for_each.over);
            bodies.push(&for_each.batch.queries);
        }
        BatchOp::Subscribe(subscribe) => {
            for source in &subscribe.subscribe {
                let mut filtered = FieldUsage::default();
                if let Some(filter) = &source.filter {
                    filtered.filter(filter);
                }
                if filtered.finish().0 {
                    bearing.insert(source.table.repo.as_str());
                }
            }
            match &subscribe.deliver {
                DeliverMode::Batch(sub) => bodies.push(&sub.batch.queries),
                DeliverMode::Call(call) => {
                    let mut params = FieldUsage::default();
                    for param in &call.params {
                        params.value(param);
                    }
                    if params.finish().0 {
                        bearing.insert(call.repo.as_str());
                    }
                }
                DeliverMode::Records | DeliverMode::Keys => {}
            }
        }
        _ => {}
    }
    let (own, producers) = usage.finish();
    if own {
        addressed(&entry.op, bearing);
    }
    for slot in producers.into_iter().chain(record_producers) {
        if let Some(producer) = queries.get(&slot) {
            addressed(&producer.op, bearing);
        }
    }
}

/// Repositories whose data the request reads, writes or subscribes to: the
/// replies and pushes are keyed by their field ids, so the request declares
/// their dictionaries.
pub fn keyed_reply_repos(root: &TMap<OpSlot, QueryEntry>) -> TFxSet<&str> {
    let mut repos = TFxSet::default();
    let mut bodies = vec![root];
    while let Some(queries) = bodies.pop() {
        for entry in queries.values() {
            match &entry.op {
                BatchOp::Read(_)
                | BatchOp::Insert(_)
                | BatchOp::Update(_)
                | BatchOp::Set(_)
                | BatchOp::Delete(_) => {
                    if let Some(table) = entry.op.table_ref() {
                        repos.insert(table.repo.as_str());
                    }
                }
                BatchOp::Call(call) => {
                    repos.insert(call.repo.as_str());
                }
                BatchOp::ChangesSince(op) => {
                    repos.insert(op.repo.as_str());
                }
                BatchOp::GetTableSchema(op) => {
                    repos.insert(op.repo.as_str());
                }
                BatchOp::DescribeTable(op) => {
                    repos.insert(op.repo.as_str());
                }
                BatchOp::Batch(sub) => bodies.push(&sub.batch.queries),
                BatchOp::ForEach(for_each) => bodies.push(&for_each.batch.queries),
                BatchOp::Subscribe(subscribe) => {
                    for source in &subscribe.subscribe {
                        repos.insert(source.table.repo.as_str());
                    }
                    match &subscribe.deliver {
                        DeliverMode::Batch(sub) => bodies.push(&sub.batch.queries),
                        DeliverMode::Call(call) => {
                            repos.insert(call.repo.as_str());
                        }
                        DeliverMode::Records | DeliverMode::Keys => {}
                    }
                }
                _ => {}
            }
        }
    }
    repos
}
