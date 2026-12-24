//! The two caches of one repository's dictionary, read as one.

use std::sync::Arc;

use crate::interner_cache::{DictionaryCache, FieldMap, InternerCacheRegistry};
use crate::Client;

/// The authorization-delivered mirror and the registry [`FieldMap`] of a
/// `(database, repository)`. Ids are append-only, so either one is valid.
#[derive(Clone)]
pub(crate) struct RepoNames {
    mirror: Option<Arc<FieldMap>>,
    registry: Arc<FieldMap>,
}

impl RepoNames {
    pub(crate) fn of(client: &Client, db: &str, repo: &str) -> Self {
        RepoNames {
            mirror: client.repo_dictionary(db, repo).map(|(_, map)| map),
            registry: client.interner_cache().get_or_create(db, repo),
        }
    }

    /// The names of a repository whose dictionary is complete, with the
    /// incarnation they belong to. `None` when it still has to be dumped.
    pub(crate) fn cached(
        dictionaries: &DictionaryCache,
        registry: &InternerCacheRegistry,
        db: &str,
        repo: &str,
    ) -> Option<(Self, [u8; 16])> {
        let (incarnation, mirror) = dictionaries.repo_dictionary(db, repo)?;
        if !mirror.is_populated() {
            return None;
        }
        let names = RepoNames {
            mirror: Some(mirror),
            registry: registry.get_or_create(db, repo),
        };
        Some((names, incarnation))
    }

    pub(crate) fn id_of(&self, name: &str) -> Option<u64> {
        self.mirror
            .as_ref()
            .and_then(|map| map.id_of(name))
            .or_else(|| self.registry.id_of(name))
    }

    pub(crate) fn name_of(&self, id: u64) -> Option<String> {
        self.mirror
            .as_ref()
            .and_then(|map| map.name_of(id))
            .or_else(|| self.registry.name_of(id))
    }
}
