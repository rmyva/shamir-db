//! What each table name of a batch held when it was authorized. A drop,
//! re-create or rename before the name resolves must not move an operation onto
//! a table nobody authorized. Grants move with a rename, so the old name is
//! left open and the new one carries them.

use std::sync::Arc;

use dashmap::DashMap;
use shamir_collections::{TFxMap, THasher};

use super::PinnedRepos;
use crate::access::{Action, Actor, ResourcePath};
use crate::engine::repo::RepoInstance;
use crate::engine::table::{TableManager, TableRegistration};
use crate::query::batch::{registration_changed, BatchError, BatchRequest};
use crate::shamir_db::shamir_db::ShamirDb;

struct Pin {
    /// `None`: the name held no table at authorization.
    registration: Option<TableRegistration>,
    actions: Vec<Action>,
}

struct Inner {
    shamir: ShamirDb,
    actor: Actor,
    db_name: String,
    repos: PinnedRepos,
    /// The batch runs DDL of its own, so a moved name may be its own doing.
    runs_ddl: bool,
    /// repo -> table -> pin
    tables: Arc<DashMap<String, TFxMap<String, Pin>, THasher>>,
}

impl Inner {
    fn live(&self, repo: &str, table: &str) -> Option<TableRegistration> {
        let db = self.shamir.get_db(&self.db_name)?;
        self.repos.resolve(&db, repo)?.table_registration(table)
    }
}

/// Empty for an actor the ACL never refuses.
pub(crate) struct NamePins(Option<Box<Inner>>);

impl NamePins {
    pub(crate) fn new(
        shamir: &ShamirDb,
        actor: &Actor,
        db_name: &str,
        repos: &PinnedRepos,
        request: &BatchRequest,
    ) -> Self {
        if never_refused(actor) {
            return Self(None);
        }
        Self(Some(Box::new(Inner {
            shamir: shamir.clone(),
            actor: actor.clone(),
            db_name: db_name.to_string(),
            repos: repos.clone(),
            runs_ddl: request.queries.values().any(|entry| entry.op.is_admin()),
            tables: Arc::new(DashMap::with_hasher_and_shard_amount(THasher::default(), 2)),
        })))
    }

    /// Reuse repository instances that an interactive transaction has already
    /// checked. Later table-name observations must not resolve them again.
    pub(crate) fn bind_repos(&mut self, repos: PinnedRepos) {
        if let Some(inner) = self.0.as_mut() {
            inner.repos = repos;
        }
    }

    /// A copy of these name pins that resolves live table names through
    /// `repos` while sharing the name observations already captured.
    pub(crate) fn with_repos(&self, repos: PinnedRepos) -> Self {
        match &self.0 {
            Some(inner) => Self(Some(Box::new(Inner {
                shamir: inner.shamir.clone(),
                actor: inner.actor.clone(),
                db_name: inner.db_name.clone(),
                repos,
                runs_ddl: inner.runs_ddl,
                tables: Arc::clone(&inner.tables),
            }))),
            None => Self(None),
        }
    }

    /// Called BEFORE the ACL check of `path`; the first capture of a name wins.
    pub(crate) fn capture(&self, path: &ResourcePath, action: Action) {
        let Some(inner) = &self.0 else {
            return;
        };
        let ResourcePath::Table { db, store, table } = path else {
            return;
        };
        if *db != inner.db_name {
            return;
        }
        let mut tables = inner.tables.entry(store.clone()).or_default();
        let pin = tables.entry(table.clone()).or_insert_with(|| Pin {
            registration: inner.live(store, table),
            actions: Vec::new(),
        });
        if !pin.actions.contains(&action) {
            pin.actions.push(action);
        }
    }

    /// Whether `resolved` is the table authorized for the name. Reads memory
    /// only; a name the batch never authorized (a cascade's child table) passes.
    pub(crate) fn is_current(&self, repo: &str, table: &str, resolved: &TableManager) -> bool {
        let Some(inner) = &self.0 else {
            return true;
        };
        let Some(tables) = inner.tables.get(repo) else {
            return true;
        };
        let Some(pin) = tables.get(table) else {
            return true;
        };
        holds(&pin.registration, resolved)
    }

    /// Settles a moved name. A batch without DDL is refused. A batch with DDL
    /// may have moved the name itself, so the table it holds now is authorized
    /// for the same actions, and `resolved` must be that table.
    pub(crate) async fn reauthorize(
        &self,
        repo: &str,
        table: &str,
        resolved: &TableManager,
    ) -> Result<(), BatchError> {
        let Some(inner) = self.0.as_ref().filter(|inner| inner.runs_ddl) else {
            return Err(registration_changed());
        };
        let before = inner.live(repo, table);
        let Some(actions) = inner
            .tables
            .get(repo)
            .and_then(|tables| tables.get(table).map(|pin| pin.actions.clone()))
        else {
            return Err(registration_changed());
        };
        let path = ResourcePath::table(inner.db_name.as_str(), repo, table);
        for action in actions {
            inner
                .shamir
                .authorize_access(&inner.actor, &path, action)
                .await
                .map_err(|_| registration_changed())?;
        }
        let after = inner.live(repo, table);
        if !same_table(&before, &after) || !holds(&after, resolved) {
            return Err(registration_changed());
        }
        if let Some(mut tables) = inner.tables.get_mut(repo) {
            if let Some(pin) = tables.get_mut(table) {
                pin.registration = after;
            }
        }
        Ok(())
    }
}

/// What one admin op's table name held before its ACL check.
pub(crate) struct NameHeld(Option<Option<TableRegistration>>);

impl NameHeld {
    pub(crate) fn observe(actor: &Actor, repo: Option<RepoInstance>, table: &str) -> Self {
        Self((!never_refused(actor)).then(|| repo.and_then(|repo| repo.table_registration(table))))
    }

    /// Refused when another table holds the name now; a name holding none is
    /// left to the op itself.
    pub(crate) fn require(
        &self,
        repo: Option<RepoInstance>,
        table: &str,
    ) -> Result<(), BatchError> {
        let Some(before) = &self.0 else {
            return Ok(());
        };
        let now = repo.and_then(|repo| repo.table_registration(table));
        if now.is_some() && !same_table(before, &now) {
            return Err(registration_changed());
        }
        Ok(())
    }
}

fn never_refused(actor: &Actor) -> bool {
    matches!(actor, Actor::System | Actor::Admin(_))
}

/// The observation holds a table, and `table` is its manager.
fn holds(registration: &Option<TableRegistration>, table: &TableManager) -> bool {
    registration.as_ref().is_some_and(|own| own.holds(table))
}

/// Both observations hold a table, and it is the same registration.
fn same_table(a: &Option<TableRegistration>, b: &Option<TableRegistration>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.same_registration(b))
}
