//! The write documents: insert, update, delete, upsert and call.

use std::rc::Rc;

use serde::Deserialize;
use shamir_client::{NameScopes, NamedBuildError};
use shamir_query_builder::batch::{Batch, Handle};
use shamir_query_builder::write::{doc, Delete, Doc, Insert, Update, UpdateReturnMode, Upsert};

use super::filter::Where;
use super::query::main_repo;
use super::value::{Literal, Record};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct InsertDoc {
    #[serde(default = "main_repo")]
    pub(super) repo: String,
    pub(super) table: String,
    rows: Vec<Record>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Returning {
    All,
    Changed,
    Unchanged,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct UpdateDoc {
    #[serde(default = "main_repo")]
    pub(super) repo: String,
    pub(super) table: String,
    #[serde(default, rename = "where")]
    pub(super) filter: Option<Where>,
    pub(super) set: Record,
    #[serde(default)]
    returning: Option<Returning>,
    #[serde(default)]
    expected_version: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct DeleteDoc {
    #[serde(default = "main_repo")]
    pub(super) repo: String,
    pub(super) table: String,
    /// Mandatory: there is no delete without a filter.
    #[serde(rename = "where")]
    pub(super) filter: Where,
    #[serde(default)]
    returning: bool,
    #[serde(default)]
    expected_version: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct UpsertDoc {
    #[serde(default = "main_repo")]
    pub(super) repo: String,
    pub(super) table: String,
    /// The fields the record is matched by.
    key: Record,
    value: Record,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct CallDoc {
    #[serde(default = "main_repo")]
    repo: String,
    pub(super) function: String,
    #[serde(default)]
    args: Vec<Literal>,
}

fn record(record: &Record) -> Doc {
    record.0.iter().fold(doc(), |doc, (key, value)| {
        doc.set_literal(key.clone(), value.clone())
    })
}

impl InsertDoc {
    pub(super) fn add(
        &self,
        alias: &str,
        batch: &mut Batch,
        names: &NameScopes,
    ) -> Result<Handle, NamedBuildError> {
        let scope = names.repo(&self.repo);
        let insert = Insert::with_repo(self.repo.clone(), self.table.clone())
            .rows(self.rows.iter().map(record));
        Ok(batch.try_insert(alias, insert, &*scope)?)
    }
}

impl UpdateDoc {
    pub(super) fn add(
        &self,
        alias: &str,
        batch: &mut Batch,
        names: &NameScopes,
    ) -> Result<Handle, NamedBuildError> {
        let scope = names.repo(&self.repo);
        let mut update = Update::with_repo(self.repo.clone(), self.table.clone())
            .set(record(&self.set))
            .scoped(Rc::clone(&scope));
        if let Some(filter) = &self.filter {
            update = update.where_(filter.lower(&*scope)?);
        }
        if let Some(returning) = self.returning {
            update = update.returning(match returning {
                Returning::All => UpdateReturnMode::All,
                Returning::Changed => UpdateReturnMode::Changed,
                Returning::Unchanged => UpdateReturnMode::Unchanged,
            });
        }
        if let Some(version) = self.expected_version {
            update = update.expected_version(version);
        }
        Ok(batch.try_update(alias, update)?)
    }
}

impl DeleteDoc {
    pub(super) fn add(
        &self,
        alias: &str,
        batch: &mut Batch,
        names: &NameScopes,
    ) -> Result<Handle, NamedBuildError> {
        let scope = names.repo(&self.repo);
        let mut delete = Delete::with_repo(self.repo.clone(), self.table.clone())
            .where_(self.filter.lower(&*scope)?)
            .scoped(Rc::clone(&scope));
        if self.returning {
            delete = delete.returning();
        }
        if let Some(version) = self.expected_version {
            delete = delete.expected_version(version);
        }
        Ok(batch.try_delete(alias, delete)?)
    }
}

impl UpsertDoc {
    pub(super) fn add(
        &self,
        alias: &str,
        batch: &mut Batch,
        names: &NameScopes,
    ) -> Result<Handle, NamedBuildError> {
        let scope = names.repo(&self.repo);
        let upsert = Upsert::with_repo(self.repo.clone(), self.table.clone())
            .key(record(&self.key))
            .value(record(&self.value))
            .scoped(Rc::clone(&scope));
        Ok(batch.try_upsert(alias, upsert)?)
    }

    pub(super) fn key_text(&self) -> String {
        self.key
            .0
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl CallDoc {
    pub(super) fn add(&self, alias: &str, batch: &mut Batch) -> Handle {
        batch.call_in_repo(
            alias,
            self.function.clone(),
            self.repo.clone(),
            self.args.iter().map(|arg| arg.0.clone()),
        )
    }
}
