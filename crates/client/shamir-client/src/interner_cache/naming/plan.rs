//! What each op slot of a sent batch answers with: the reply carries only
//! slots and field ids, so the client keeps repositories and output labels.

use std::sync::Arc;

use shamir_collections::{TFxMap, TFxSet, TMap};
use shamir_query_types::batch::{BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::read::{
    admin_reply_key, AggregateField, FieldTarget, IdPath, OpSlot, ReadQuery, SelectItem,
};
use shamir_query_types::subscribe::DeliverMode;

use crate::error::ClientError;

/// Output labels declared by the query builder for one built read.
pub(crate) type Declared = (ReadQuery, Vec<Option<String>>);

/// Ids lowered for names that match nothing, back to their spellings.
pub(crate) type Absent = TFxMap<u64, String>;

/// Where one output label comes from. Ids are spelled when the reply arrives.
#[derive(Debug)]
pub(crate) enum LabelSpec {
    Text(String),
    LastSegment(IdPath),
    /// `head_a.b`, lowercased as a whole for built-in aggregates.
    Prefixed {
        head: String,
        path: IdPath,
        lower: bool,
    },
}

impl LabelSpec {
    /// The label, or the first path id `lookup` cannot spell.
    pub(crate) fn resolve(&self, lookup: &dyn Fn(u64) -> Option<String>) -> Result<String, u64> {
        let spell = |id: u64| lookup(id).ok_or(id);
        Ok(match self {
            LabelSpec::Text(label) => label.clone(),
            LabelSpec::LastSegment(path) => {
                let last = path.segments().last().map_or(0, |id| id.get());
                spell(last)?
            }
            LabelSpec::Prefixed { head, path, lower } => {
                let mut names = Vec::with_capacity(path.segments().len());
                for id in path.segments() {
                    names.push(spell(id.get())?);
                }
                let label = format!("{head}_{}", names.join("."));
                if *lower {
                    label.to_lowercase()
                } else {
                    label
                }
            }
        })
    }
}

#[derive(Debug)]
pub(crate) struct SubscribePlan {
    /// Repository of every source, by source ordinal.
    pub(crate) sources: Vec<String>,
    /// Reply of a reactive batch or call.
    pub(crate) reactive: Option<NamePlan>,
}

#[derive(Debug)]
pub(crate) enum SlotPlan {
    Read {
        repo: String,
        labels: Vec<(u64, LabelSpec)>,
    },
    Rows {
        repo: String,
    },
    Call {
        repo: String,
    },
    Batch(NamePlan),
    ForEach(NamePlan),
    Subscribe(Arc<SubscribePlan>),
    /// A positional admin reply, named by its [`admin_reply_key`].
    Admin(&'static str),
    /// Other replies that carry no field ids.
    Opaque,
}

impl SlotPlan {
    pub(crate) fn read(query: &ReadQuery, declared: &[Declared]) -> Result<Self, ClientError> {
        let mut matching = declared.iter().filter(|(built, _)| built == query);
        let names = matching.next().map(|(_, names)| names.as_slice());
        if matching.any(|(_, other)| Some(other.as_slice()) != names) {
            return Err(ClientError::Protocol(format!(
                "two reads of table '{}' are the same query with different output labels; make the queries differ or use the same labels",
                query.from.table
            )));
        }
        Ok(SlotPlan::Read {
            repo: query.from.repo.clone(),
            labels: output_labels(query, names.unwrap_or_default()),
        })
    }

    pub(crate) fn collect_repos(&self, out: &mut TFxSet<String>) {
        match self {
            SlotPlan::Read { repo, .. } | SlotPlan::Rows { repo } | SlotPlan::Call { repo } => {
                out.insert(repo.clone());
            }
            SlotPlan::Batch(inner) | SlotPlan::ForEach(inner) => inner.collect_repos(out),
            SlotPlan::Subscribe(subscribe) => {
                out.extend(subscribe.sources.iter().cloned());
                if let Some(reactive) = &subscribe.reactive {
                    reactive.collect_repos(out);
                }
            }
            SlotPlan::Admin(_) | SlotPlan::Opaque => {}
        }
    }
}

/// Output slot -> label of a projected or grouped read.
fn output_labels(query: &ReadQuery, declared: &[Option<String>]) -> Vec<(u64, LabelSpec)> {
    let items = &query.select.items;
    let star = items.is_empty() || items.iter().any(|item| matches!(item, SelectItem::All));
    let mut labels = Vec::new();
    if !star {
        for (ordinal, item) in items.iter().enumerate() {
            let slot = item_slot(item).unwrap_or(ordinal as u64);
            let spec = match declared.get(ordinal).and_then(Option::as_ref) {
                Some(name) => LabelSpec::Text(name.clone()),
                None => default_label(item),
            };
            labels.push((slot, spec));
        }
    }
    if let Some(group) = &query.group_by {
        for (path, slot) in group.fields.iter().zip(&group.output_slots) {
            // A key that reuses a selected slot keeps that item's label.
            if slot.0 >= items.len() as u64 {
                labels.push((slot.0, LabelSpec::LastSegment(path.clone())));
            }
        }
    }
    labels
}

fn item_slot(item: &SelectItem) -> Option<u64> {
    match item {
        SelectItem::All => None,
        SelectItem::Field { alias, .. }
        | SelectItem::Aggregate { alias, .. }
        | SelectItem::CountAll { alias }
        | SelectItem::AggregateFn { alias, .. }
        | SelectItem::Function { alias, .. }
        | SelectItem::Expression { alias, .. } => Some(alias.0),
    }
}

/// The label an item gets when the query declares none.
fn default_label(item: &SelectItem) -> LabelSpec {
    match item {
        SelectItem::All => LabelSpec::Text("*".to_owned()),
        SelectItem::Field { path, .. } => match path {
            FieldTarget::Source(path) => LabelSpec::LastSegment(path.clone()),
            FieldTarget::RecordIdentity => LabelSpec::Text("_id".to_owned()),
            FieldTarget::Output(_) => LabelSpec::Text("field".to_owned()),
        },
        SelectItem::CountAll { .. } => LabelSpec::Text("count".to_owned()),
        SelectItem::Aggregate { func, field, .. } => {
            let head = format!("{func:?}").to_lowercase();
            match field {
                AggregateField::Field(path) => LabelSpec::Prefixed {
                    head,
                    path: path.clone(),
                    lower: true,
                },
                AggregateField::All => LabelSpec::Text(head),
            }
        }
        SelectItem::AggregateFn { name, field, .. } => match field {
            AggregateField::Field(path) => LabelSpec::Prefixed {
                head: name.clone(),
                path: path.clone(),
                lower: false,
            },
            AggregateField::All => LabelSpec::Text(name.clone()),
        },
        SelectItem::Function { name, .. } => LabelSpec::Text(name.clone()),
        SelectItem::Expression { .. } => LabelSpec::Text("expr".to_owned()),
    }
}

/// Plans of one batch body, by op slot.
#[derive(Debug, Default)]
pub(crate) struct NamePlan {
    pub(crate) slots: TFxMap<u64, SlotPlan>,
}

impl NamePlan {
    pub(crate) fn of(
        request: &BatchRequest,
        declared: &[Declared],
    ) -> Result<NamePlan, ClientError> {
        Self::of_queries(&request.queries, declared)
    }

    fn of_queries(
        queries: &TMap<OpSlot, QueryEntry>,
        declared: &[Declared],
    ) -> Result<NamePlan, ClientError> {
        let mut plan = NamePlan::default();
        for (slot, entry) in queries {
            let slot_plan = match &entry.op {
                BatchOp::Read(query) => SlotPlan::read(query, declared)?,
                BatchOp::Insert(_) | BatchOp::Update(_) | BatchOp::Set(_) | BatchOp::Delete(_) => {
                    match entry.op.table_ref() {
                        Some(table) => SlotPlan::Rows {
                            repo: table.repo.clone(),
                        },
                        None => SlotPlan::Opaque,
                    }
                }
                BatchOp::Call(call) => SlotPlan::Call {
                    repo: call.repo.clone(),
                },
                BatchOp::Batch(sub) => {
                    SlotPlan::Batch(Self::of_queries(&sub.batch.queries, declared)?)
                }
                BatchOp::ForEach(for_each) => {
                    SlotPlan::ForEach(Self::of_queries(&for_each.batch.queries, declared)?)
                }
                BatchOp::Subscribe(subscribe) => {
                    let reactive = match &subscribe.deliver {
                        DeliverMode::Batch(sub) => {
                            Some(Self::of_queries(&sub.batch.queries, declared)?)
                        }
                        DeliverMode::Call(call) => {
                            let mut plan = NamePlan::default();
                            let call = SlotPlan::Call {
                                repo: call.repo.clone(),
                            };
                            plan.slots.insert(0, call);
                            Some(plan)
                        }
                        DeliverMode::Records | DeliverMode::Keys => None,
                    };
                    SlotPlan::Subscribe(Arc::new(SubscribePlan {
                        sources: subscribe
                            .subscribe
                            .iter()
                            .map(|source| source.table.repo.clone())
                            .collect(),
                        reactive,
                    }))
                }
                op => admin_reply_key(op).map_or(SlotPlan::Opaque, SlotPlan::Admin),
            };
            plan.slots.insert(slot.0, slot_plan);
        }
        Ok(plan)
    }

    pub(crate) fn collect_repos(&self, out: &mut TFxSet<String>) {
        for slot in self.slots.values() {
            slot.collect_repos(out);
        }
    }
}
