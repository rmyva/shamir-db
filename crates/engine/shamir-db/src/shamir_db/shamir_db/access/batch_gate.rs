use shamir_types::core::own_frame::on_heap;
use std::hash::BuildHasher;

use dashmap::DashMap;
use shamir_collections::THasher;
use shamir_engine::query::batch::Authorized;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath, ResourcePathRef};

use crate::access::Action;
use crate::query::batch::BatchError;
use crate::query::batch::BatchRequest;
use crate::shamir_db::shamir_db::ShamirDb;

pub(in crate::shamir_db::shamir_db) struct AclMemo {
    pub(super) metas: DashMap<u64, Vec<(ResourcePath, ResourceMeta)>, THasher>,
    pub(super) membership: DashMap<(u64, u64), bool, THasher>,
}

impl Default for AclMemo {
    fn default() -> Self {
        Self {
            metas: DashMap::with_hasher_and_shard_amount(THasher::default(), 2),
            membership: DashMap::with_hasher_and_shard_amount(THasher::default(), 2),
        }
    }
}

impl AclMemo {
    fn hash(path: ResourcePathRef<'_>) -> u64 {
        THasher::default().hash_one(path)
    }

    pub(super) fn meta(&self, path: ResourcePathRef<'_>) -> Option<ResourceMeta> {
        self.metas.get(&Self::hash(path)).and_then(|bucket| {
            bucket
                .iter()
                .find(|(key, _)| key.as_ref() == path)
                .map(|(_, meta)| meta.clone())
        })
    }

    pub(super) fn insert_meta(&self, path: ResourcePathRef<'_>, meta: ResourceMeta) {
        let mut bucket = self.metas.entry(Self::hash(path)).or_default();
        if let Some((_, value)) = bucket.iter_mut().find(|(key, _)| key.as_ref() == path) {
            *value = meta;
        } else {
            bucket.push((path.to_owned(), meta));
        }
    }
}

struct BatchAccessGate<'a> {
    db: &'a ShamirDb,
    memo: AclMemo,
    observe: &'a (dyn Fn(&ResourcePath, Action) + Send + Sync),
}

#[async_trait::async_trait]
impl shamir_engine::query::batch::AccessGate for BatchAccessGate<'_> {
    async fn check(
        &self,
        actor: &Actor,
        path: &ResourcePath,
        action: Action,
    ) -> Result<(), crate::access::AccessError> {
        (self.observe)(path, action);
        self.db
            .authorize_access_in(actor, path, action, Some(&self.memo))
            .await
    }

    fn table_probe_supported(&self) -> bool {
        true
    }

    async fn table_read_exists(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
    ) -> Result<Option<bool>, crate::access::AccessError> {
        Ok(self
            .db
            .catalogue_table_exists(db_name, repo_name, table_name))
    }
}

impl ShamirDb {
    /// Catalogue membership probe for batch READ preflight; does not load table cells.
    pub(crate) fn catalogue_table_exists(
        &self,
        db_name: &str,
        repo_name: &str,
        table_name: &str,
    ) -> Option<bool> {
        let db = self.get_db(db_name)?;
        let repo = db.get_repo(repo_name)?;
        Some(repo.has_table(table_name))
    }

    /// Whether `actor` may run every operation of `request`: the check each
    /// execution begins with, and nothing else of it.
    pub async fn check_batch_rights(
        &self,
        request: &BatchRequest,
        actor: Actor,
        db_name: &str,
    ) -> Result<(), BatchError> {
        self.authorize_batch(request, actor, db_name)
            .await
            .map(drop)
    }

    pub(crate) async fn authorize_batch<'r>(
        &self,
        request: &'r BatchRequest,
        actor: Actor,
        db_name: &'r str,
    ) -> Result<Authorized<'r>, BatchError> {
        self.authorize_batch_observed(request, actor, db_name, &|_, _| {})
            .await
    }

    /// [`Self::authorize_batch`], with `observe` told of every ACL check
    /// BEFORE it runs.
    pub(crate) async fn authorize_batch_observed<'r>(
        &self,
        request: &'r BatchRequest,
        actor: Actor,
        db_name: &'r str,
        observe: &(dyn Fn(&ResourcePath, Action) + Send + Sync),
    ) -> Result<Authorized<'r>, BatchError> {
        let gate = BatchAccessGate {
            db: self,
            memo: AclMemo::default(),
            observe,
        };
        on_heap(|| Authorized::authorize(request, actor, db_name, &gate)).await
    }
}

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
