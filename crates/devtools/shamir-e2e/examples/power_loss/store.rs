//! The database as both child roles use it; every request goes through the
//! query builder.

use std::path::Path;
use std::rc::Rc;

use shamir_db::query::batch::BatchResponse;
use shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::{Batch, Durability};
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::write::Insert;
use shamir_query_builder::{ddl, doc, Query};
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, ScopeTable};
use shamir_query_types::write::DVal;

use crate::ledger::{Plan, TABLES};

const DB: &str = "pldb";
const FIELDS: [&str; 3] = ["key", "tag", "pad"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Row {
    pub key: String,
    pub tag: String,
    pub pad: String,
}

struct Scope {
    resolver: Rc<dyn FieldResolver>,
    table: ScopeTable,
    ids: [FieldId; 3],
}

pub struct Store(ShamirDb);

impl Store {
    pub async fn open(data: &Path) -> Result<Self, String> {
        ShamirDb::init(SystemStoreConfig::Fjall(data.join("system")))
            .await
            .map(Self)
            .map_err(|e| format!("open: {e}"))
    }

    async fn run(&self, batch: Batch) -> Result<BatchResponse, String> {
        let request = batch.try_build().map_err(|e| format!("encode: {e:?}"))?;
        self.0
            .execute(DB, &request)
            .await
            .map_err(|e| e.to_string())
    }

    /// The repository's field dictionary; `mint` registers missing names.
    async fn scope(&self, repo: &str, mint: bool) -> Result<Scope, String> {
        let instance = self
            .0
            .get_db(DB)
            .and_then(|db| db.get_repo(repo))
            .ok_or_else(|| format!("repository {repo} is missing"))?;
        let permit = instance
            .write_domain()
            .admit()
            .await
            .map_err(|e| e.to_string())?;
        let fence = instance
            .dictionary_incarnation_admitted(&permit)
            .await
            .map_err(|e| e.to_string())?;
        let manager = instance.repo_interner().await.map_err(|e| e.to_string())?;
        let interner = manager.get().await.map_err(|e| e.to_string())?;
        let mut dictionary = LocalFieldDictionary::new();
        let mut ids = Vec::with_capacity(FIELDS.len());
        for field in FIELDS {
            let key = if mint {
                interner
                    .touch_ind(field)
                    .map_err(|e| e.to_string())?
                    .into_key()
            } else {
                interner
                    .get_ind(field)
                    .ok_or_else(|| format!("field name {field} of {repo} is gone"))?
            };
            let id = FieldId::new(key.id()).ok_or("zero field id")?;
            dictionary.touch(field, id).map_err(|e| format!("{e:?}"))?;
            ids.push(id);
        }
        if mint {
            manager.persist().await.map_err(|e| e.to_string())?;
        }
        Ok(Scope {
            resolver: Rc::new(dictionary),
            table: ScopeTable {
                repo: repo.to_string(),
                incarnation: fence.incarnation.to_vec(),
            },
            ids: ids.try_into().map_err(|_| "field count")?,
        })
    }

    /// Creates the database, the repository and its tables where missing.
    pub async fn create_repo(&self, repo: &str) -> Result<(), String> {
        if self.0.get_db(DB).is_none() {
            self.0.create_db(DB).await.map_err(|e| e.to_string())?;
        }
        let mut batch = Batch::new();
        batch.id(1);
        batch.create_repo("repo", ddl::create_repo(repo).if_not_exists());
        self.run(batch).await?;
        for table in TABLES {
            let mut batch = Batch::new();
            batch.id(2);
            batch.create_table("table", ddl::create_table(table).repo(repo).if_not_exists());
            self.run(batch).await?;
        }
        self.scope(repo, true).await.map(drop)
    }

    pub async fn create_indexes(&self, repo: &str) -> Result<(), String> {
        let scope = self.scope(repo, false).await?;
        for (name, table, field, unique) in [
            ("orders_key", TABLES[0], "key", true),
            ("orders_tag", TABLES[0], "tag", false),
            ("events_tag", TABLES[1], "tag", false),
        ] {
            let mut index = ddl::create_index(name, table).field(field).repo(repo);
            if unique {
                index = index.unique();
            }
            let op = index
                .build(scope.resolver.as_ref())
                .map_err(|e| format!("{e:?}"))?;
            let mut batch = Batch::new();
            batch.id(3);
            batch.scopes([scope.table.clone()]);
            batch.create_index("index", op);
            self.run(batch).await?;
        }
        Ok(())
    }

    /// Writes `plan`; `Ok` is the acknowledgement.
    pub async fn write(&self, repo: &str, plan: &Plan, synced: bool) -> Result<(), String> {
        let scope = self.scope(repo, false).await?;
        let transactional = plan.tables.len() > 1;
        let mut batch = Batch::new();
        batch.id(4);
        batch.scopes([scope.table.clone()]);
        if transactional {
            batch.transactional();
        }
        if synced {
            batch.durability(Durability::Synced);
        }
        for table in plan.tables {
            let insert = Insert::with_repo(repo, *table)
                .row(doc! {
                    "key" => plan.key.as_str(),
                    "tag" => plan.tag.as_str(),
                    "pad" => plan.pad.as_str()
                })
                .build(scope.resolver.as_ref())
                .map_err(|e| format!("{e:?}"))?;
            batch.insert(*table, insert);
        }
        let response = self.run(batch).await?;
        if transactional {
            let info = response.transaction.ok_or("no transaction receipt")?;
            if info.status != TransactionStatus::Committed || info.error.is_some() {
                return Err(format!("not acknowledged: {info:?}"));
            }
        }
        Ok(())
    }

    /// Rows of `table`, all of them or those with `field == value`, and the
    /// index the engine says it used.
    pub async fn read(
        &self,
        repo: &str,
        table: &str,
        filter: Option<(&str, &str)>,
    ) -> Result<(Vec<Row>, Option<String>), String> {
        let scope = self.scope(repo, false).await?;
        let mut query = Query::with_repo(repo, table).with_scope(Rc::clone(&scope.resolver));
        if let Some((field, value)) = filter {
            query = query.where_eq(field, value);
        }
        let mut batch = Batch::new();
        batch.id(5);
        batch.scopes([scope.table.clone()]);
        batch
            .try_query("rows", query)
            .map_err(|e| format!("{e:?}"))?;
        let response = self.run(batch).await?;
        let result = &response.results[&OpSlot(0)];
        let mut rows = Vec::with_capacity(result.records.len());
        for record in &result.records {
            let QueryRecord::Full(DVal::Map(map), _) = record else {
                return Err(format!("{repo}.{table}: unexpected record {record:?}"));
            };
            let text = |id: &FieldId| match map.get(id) {
                Some(DVal::String(text)) => Ok(text.clone()),
                other => Err(format!("{repo}.{table}: damaged field {other:?}")),
            };
            rows.push(Row {
                key: text(&scope.ids[0])?,
                tag: text(&scope.ids[1])?,
                pad: text(&scope.ids[2])?,
            });
        }
        let index = result.stats.as_ref().and_then(|s| s.index_used.clone());
        Ok((rows, index))
    }
}
