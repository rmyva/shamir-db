//! The batch document: a list of operations with the batch options.

use serde::Deserialize;
use shamir_client::{IsolationLevel, NameScopes, NamedBuildError};
use shamir_query_builder::batch::{Batch, Durability, Handle, IndexVisibility, Isolation};
use shamir_query_types::batch::BatchLimits;

use super::query::QueryDoc;
use super::write::{CallDoc, DeleteDoc, InsertDoc, UpdateDoc, UpsertDoc};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::shell) enum OpDoc {
    Query(Box<QueryDoc>),
    Insert(Box<InsertDoc>),
    Update(Box<UpdateDoc>),
    Delete(Box<DeleteDoc>),
    Upsert(Box<UpsertDoc>),
    Call(Box<CallDoc>),
}

#[derive(Debug, Clone, Copy, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub(in crate::shell) enum IsolationArg {
    Snapshot,
    Serializable,
    Pessimistic,
}

impl IsolationArg {
    pub(in crate::shell) fn level(self) -> IsolationLevel {
        match self {
            Self::Snapshot => IsolationLevel::Snapshot,
            Self::Serializable => IsolationLevel::Serializable,
            Self::Pessimistic => IsolationLevel::Pessimistic,
        }
    }

    fn builder(self) -> Isolation {
        match self {
            Self::Snapshot => Isolation::Snapshot,
            Self::Serializable => Isolation::Serializable,
            Self::Pessimistic => Isolation::Pessimistic,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DurabilityDoc {
    Buffered,
    Synced,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum VisibilityDoc {
    Sync,
    Async,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct BatchDoc {
    pub(in crate::shell) ops: Vec<OpDoc>,
    #[serde(default)]
    pub(in crate::shell) transaction: bool,
    #[serde(default)]
    isolation: Option<IsolationArg>,
    #[serde(default)]
    durability: Option<DurabilityDoc>,
    #[serde(default)]
    index_visibility: Option<VisibilityDoc>,
    #[serde(default)]
    limits: Option<BatchLimits>,
}

impl BatchDoc {
    /// A batch of one operation with the default options.
    pub(in crate::shell) fn single(op: OpDoc) -> Self {
        Self {
            ops: vec![op],
            transaction: false,
            isolation: None,
            durability: None,
            index_visibility: None,
            limits: None,
        }
    }

    pub(in crate::shell) fn build(
        &self,
        batch: &mut Batch,
        names: &NameScopes,
    ) -> Result<Vec<Handle>, NamedBuildError> {
        if self.transaction {
            batch.transactional();
        }
        if let Some(isolation) = self.isolation {
            batch.isolation(isolation.builder());
        }
        if let Some(durability) = self.durability {
            batch.durability(match durability {
                DurabilityDoc::Buffered => Durability::Buffered,
                DurabilityDoc::Synced => Durability::Synced,
            });
        }
        if let Some(visibility) = self.index_visibility {
            batch.index_visibility(match visibility {
                VisibilityDoc::Sync => IndexVisibility::Sync,
                VisibilityDoc::Async => IndexVisibility::Async,
            });
        }
        if let Some(limits) = &self.limits {
            batch.limits(limits.clone());
        }
        self.ops
            .iter()
            .enumerate()
            .map(|(index, op)| -> Result<Handle, NamedBuildError> {
                let alias = format!("op{index}");
                match op {
                    OpDoc::Query(query) => Ok(batch.try_query(alias, query.build(names)?)?),
                    OpDoc::Insert(insert) => insert.add(&alias, batch, names),
                    OpDoc::Update(update) => update.add(&alias, batch, names),
                    OpDoc::Delete(delete) => delete.add(&alias, batch, names),
                    OpDoc::Upsert(upsert) => upsert.add(&alias, batch, names),
                    OpDoc::Call(call) => Ok(call.add(&alias, batch)),
                }
            })
            .collect()
    }

    /// Whether any operation may change data.
    pub(in crate::shell) fn writes(&self) -> bool {
        self.ops.iter().any(|op| !matches!(op, OpDoc::Query(_)))
    }

    /// What the destructive operations lose in `db`; `None` when none is.
    pub(in crate::shell) fn loss(&self, db: &str) -> Option<String> {
        let lost: Vec<String> = self
            .ops
            .iter()
            .filter_map(|op| match op {
                OpDoc::Delete(delete) => Some(format!(
                    "every record of {db}/{}/{} where {}",
                    delete.repo,
                    delete.table,
                    delete.filter.text()
                )),
                OpDoc::Update(update) => Some(format!(
                    "the old values of [{}] in {} of {db}/{}/{}",
                    update
                        .set
                        .0
                        .iter()
                        .map(|(name, _)| name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    update.filter.as_ref().map_or_else(
                        || "every record".to_owned(),
                        |filter| format!("every record matching {}", filter.text())
                    ),
                    update.repo,
                    update.table,
                )),
                OpDoc::Upsert(upsert) => Some(format!(
                    "the old values of the record of {db}/{}/{} matched by [{}], if there is one",
                    upsert.repo,
                    upsert.table,
                    upsert.key_text()
                )),
                _ => None,
            })
            .collect();
        (!lost.is_empty()).then(|| lost.join("; "))
    }
}

#[cfg(test)]
#[path = "../../../tests/documents_tests.rs"]
mod documents_tests;
