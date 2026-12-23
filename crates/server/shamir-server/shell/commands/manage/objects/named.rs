//! Definitions that carry field names: they are lowered through the
//! repository dictionary, like the data commands.

use serde::Deserialize;
use serde_json::Value;
use shamir_client::NamedBuildError;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::{FieldId, OpSlot};

use super::plan::{project, Reply};
use super::schema::{lower_rules, RuleDoc, SchemaDoc, TableDoc};
use crate::shell::commands::data::document::field_path;
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::ShellError;

/// The definition of one index, from flags or from a migration document.
#[derive(Debug, Clone, Deserialize, clap::Args)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct IndexSpec {
    #[serde(default = "main_repo")]
    pub(super) repo: String,
    pub(super) table: String,
    pub(super) name: String,
    /// Indexed field (`a.b`); repeat for a composite index.
    #[arg(long = "field", value_name = "PATH", required = true)]
    fields: Vec<String>,
    #[serde(default)]
    #[arg(long)]
    unique: bool,
    #[serde(default)]
    #[arg(long)]
    sorted: bool,
    /// Field stored in a sorted index.
    #[serde(default)]
    #[arg(long, value_name = "PATH")]
    include: Vec<String>,
    /// `btree`, `fts`, `functional` or `vector`; a hash index without it.
    #[serde(default)]
    #[arg(long, value_name = "KIND")]
    kind: Option<String>,
    #[serde(default)]
    #[arg(long, value_name = "NAME")]
    tokenizer: Option<String>,
    #[serde(default)]
    #[arg(long, value_name = "NAME")]
    language: Option<String>,
    #[serde(default)]
    #[arg(long, value_name = "NAME")]
    func: Option<String>,
    #[serde(default)]
    #[arg(long, value_name = "N")]
    dim: Option<u32>,
    #[serde(default)]
    #[arg(long, value_name = "NAME")]
    metric: Option<String>,
    #[serde(default)]
    #[arg(long, value_name = "NAME")]
    quantization: Option<String>,
    #[serde(default)]
    #[arg(long)]
    if_not_exists: bool,
}

fn main_repo() -> String {
    "main".to_owned()
}

/// Resolves every spelling: a definition is checked before anything is sent.
pub(super) struct AnyName;

impl FieldResolver for AnyName {
    fn field(&self, _name: &str) -> Result<FieldId, DictError> {
        FieldId::new(1).ok_or(DictError::InvalidFieldId(1))
    }
}

impl IndexSpec {
    pub(super) fn build(&self, scope: &dyn FieldResolver) -> Result<BatchOp, NamedBuildError> {
        let paths = |items: &[String]| {
            items
                .iter()
                .map(|item| field_path(item).map_err(NamedBuildError::Other))
                .collect::<Result<Vec<_>, _>>()
        };
        let mut index = ddl::create_index(self.name.clone(), self.table.clone())
            .repo(self.repo.clone())
            .fields(paths(&self.fields)?);
        if !self.include.is_empty() {
            index = index.include(paths(&self.include)?);
        }
        if self.unique {
            index = index.unique();
        }
        if self.sorted {
            index = index.sorted();
        }
        if let Some(kind) = &self.kind {
            index = index.index_type(kind.clone());
        }
        if let Some(tokenizer) = &self.tokenizer {
            index = index.fts_tokenizer(tokenizer.clone());
        }
        if let Some(language) = &self.language {
            index = index.fts_language(language.clone());
        }
        if let Some(func) = &self.func {
            index = index.functional_op(func.clone());
        }
        if let Some(dim) = self.dim {
            index = index.vector_dim(dim);
        }
        if let Some(metric) = &self.metric {
            index = index.vector_metric(metric.clone());
        }
        if let Some(quantization) = &self.quantization {
            index = index.vector_quantization(quantization.clone());
        }
        if self.if_not_exists {
            index = index.if_not_exists();
        }
        Ok(index.try_build(scope)?)
    }
}

pub(in crate::shell) enum DdlWork {
    CreateTable {
        repo: String,
        table: String,
        if_not_exists: bool,
        doc: TableDoc,
    },
    CreateIndex(Box<IndexSpec>),
    SetSchema {
        repo: String,
        table: String,
        doc: SchemaDoc,
    },
    AddRule {
        repo: String,
        table: String,
        rule: Box<RuleDoc>,
    },
    RemoveRule {
        repo: String,
        table: String,
        path: Vec<String>,
    },
}

impl DdlWork {
    /// The repository whose dictionary spells the field names.
    pub(super) fn repo(&self) -> &str {
        match self {
            Self::CreateTable { repo, .. }
            | Self::SetSchema { repo, .. }
            | Self::AddRule { repo, .. }
            | Self::RemoveRule { repo, .. } => repo,
            Self::CreateIndex(index) => &index.repo,
        }
    }

    pub(super) fn build(&self, scope: &dyn FieldResolver) -> Result<BatchOp, NamedBuildError> {
        Ok(match self {
            Self::CreateTable {
                repo,
                table,
                if_not_exists,
                doc,
            } => {
                let mut create = ddl::create_table(table.clone()).repo(repo.clone());
                if !doc.schema.is_empty() {
                    create = create.schema(lower_rules(&doc.schema, scope)?);
                }
                if let Some(retention) = &doc.retention {
                    create = create.retention(retention.clone());
                }
                if *if_not_exists {
                    create = create.if_not_exists();
                }
                create.build()
            }
            Self::CreateIndex(index) => index.build(scope)?,
            Self::SetSchema { repo, table, doc } => {
                let mut set = ddl::set_table_schema(table.clone())
                    .repo(repo.clone())
                    .rules(lower_rules(&doc.rules, scope)?);
                if let Some(version) = doc.expected_version {
                    set = set.expected_version(version);
                }
                set.build()
            }
            Self::AddRule { repo, table, rule } => ddl::add_schema_rule(table.clone())
                .repo(repo.clone())
                .rule(rule.lower(scope)?)
                .build(scope)?,
            Self::RemoveRule { repo, table, path } => {
                ddl::remove_schema_rule(table.clone(), path.clone())
                    .repo(repo.clone())
                    .build(scope)?
            }
        })
    }

    /// cancel-safe: NO — the definition may already be changed.
    pub(super) async fn run(self, client: &SessionClient, db: &str) -> Result<Value, ShellError> {
        let reply = client
            .sdk()
            .execute_named(db, |batch, names| {
                let op = self.build(&*names.repo(self.repo()))?;
                Ok(batch.op("ddl", op).slot())
            })
            .await
            .map_err(request_error)?;
        let result = reply
            .response
            .results
            .get(&OpSlot(reply.handles))
            .ok_or(ShellError::Server)?;
        project(Reply::Ack, result)
    }
}
