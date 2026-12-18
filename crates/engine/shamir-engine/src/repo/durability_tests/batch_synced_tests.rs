//! Request-level `durability: "synced"` (d): the batch's write becomes
//! immediately servable over replication — R covers its commit version the
//! moment the batch returns, without waiting for the 250 ms background
//! fsync.

use shamir_query_builder::batch::{Batch, Durability};
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::write::{self, doc};
use shamir_query_types::batch::VisibilityWait;
use shamir_storage::error::DbResult;
use shamir_types::access::Actor;

use crate::query::batch::{execute_batch_unchecked, BatchResolver, TableResolver};
use crate::query::TableRef;
use shamir_query_types::read::ScopeTable;

use crate::repo::RepoInstance;
use crate::table::TableManager;

use super::helpers;

const STATUS: VisibilityWait = VisibilityWait::Bounded { timeout_ms: 0 };

struct Resolver(RepoInstance);

/// Wire scope for a batch request: the repo's live dictionary-incarnation
/// fence via the public admission path (ops use the TableRef default repo
/// "main").
async fn wire_scope(repo: &RepoInstance) -> ScopeTable {
    let permit = repo.write_domain().admit().await.unwrap();
    let fence = repo.dictionary_incarnation_admitted(&permit).await.unwrap();
    ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    }
}

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table: &TableRef) -> DbResult<TableManager> {
        self.0.get_table(&table.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _: &str) -> DbResult<crate::tx::RepoCore> {
        Ok(self.0.core.clone())
    }
}

struct Scope(Vec<(String, u64)>);

impl FieldResolver for Scope {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        self.0
            .iter()
            .find(|(spelling, _)| spelling == name)
            .and_then(|(_, id)| shamir_query_types::read::FieldId::new(*id))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

#[tokio::test]
async fn request_synced_makes_its_write_immediately_servable() {
    // DEFAULT policy (Buffered): only the request's own durability can
    // raise R here.
    let fx = helpers::disk_repo("request_synced_batch").await;
    let table = fx.repo.get_table("items").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    interner.touch_ind("name").unwrap();
    let scope = Scope(vec![(
        "name".to_string(),
        interner.get_ind("name").unwrap().id(),
    )]);
    let mut batch = Batch::new();
    batch
        .transactional()
        .visibility_wait(STATUS)
        .durability(Durability::Synced);
    batch.scopes([wire_scope(&fx.repo).await]);
    batch
        .try_insert(
            "written",
            write::insert("items").row(doc().set("name", "v").unwrap()),
            &scope,
        )
        .unwrap();
    let resolver = Resolver(fx.repo.clone());
    let task = tokio::spawn(async move {
        execute_batch_unchecked(&batch.build(), &resolver, None, None, Actor::System, "test").await
    });
    let response = task.await.unwrap().unwrap();
    let version = response.transaction.unwrap().commit_version.unwrap();
    // No wait, no sleep: the batch's flush_if_synced_durability already
    // routed sync_now, which samples W before its fsync — R >= version NOW.
    assert!(
        fx.repo.wal_group().await.unwrap().recoverable_through() >= version,
        "request-level synced must publish R >= the batch version immediately"
    );
}
