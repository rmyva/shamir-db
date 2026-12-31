//! What a batch needs from each repository's dictionary, and how to learn it
//! before lowering (ops 60/61).

use std::sync::Arc;

use shamir_collections::{TFxMap, TFxSet, TMap};
use shamir_query_types::batch::{keyed_reply_repos, BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::read::{OpSlot, ReadQuery, SelectItem, Temporal};
use shamir_query_types::subscribe::DeliverMode;

use super::scopes::{NameScopes, Resolution};
use crate::error::ClientError;
use crate::interner_cache::naming::RepoNames;
use crate::interner_cache::ops::Fenced;
use crate::Client;

/// Names the server attaches to history rows only when they are registered.
pub(super) const HISTORY_NAMES: [&str; 2] = ["_version", "_ts"];

/// A `SELECT *` over history.
pub(super) fn is_full_history(query: &ReadQuery) -> bool {
    let items = &query.select.items;
    matches!(query.temporal, Temporal::History { .. })
        && (items.is_empty() || items.iter().any(|item| matches!(item, SelectItem::All)))
}

pub(super) struct Analysis {
    /// Repositories the batch reads or writes: they need a scope table entry.
    pub(super) row_repos: TFxSet<String>,
    /// Repositories this batch creates or renames, by their new names.
    pub(super) created: TFxSet<String>,
    pub(super) history: TFxSet<String>,
    pub(super) reads_only: bool,
}

pub(super) fn analyze(request: &BatchRequest) -> Analysis {
    let mut analysis = Analysis {
        row_repos: keyed_reply_repos(&request.queries)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        created: TFxSet::default(),
        history: TFxSet::default(),
        reads_only: true,
    };
    visit(&request.queries, &mut analysis);
    analysis
}

fn visit(queries: &TMap<OpSlot, QueryEntry>, analysis: &mut Analysis) {
    for entry in queries.values() {
        match &entry.op {
            BatchOp::Read(query) => {
                if is_full_history(query) {
                    analysis.history.insert(query.from.repo.clone());
                }
            }
            BatchOp::Insert(_) | BatchOp::Update(_) | BatchOp::Set(_) | BatchOp::Delete(_) => {
                analysis.reads_only = false;
            }
            BatchOp::Batch(sub) => visit(&sub.batch.queries, analysis),
            BatchOp::ForEach(for_each) => visit(&for_each.batch.queries, analysis),
            BatchOp::Subscribe(subscribe) => {
                if let DeliverMode::Batch(sub) = &subscribe.deliver {
                    visit(&sub.batch.queries, analysis);
                }
            }
            BatchOp::CreateRepo(op) => {
                analysis.reads_only = false;
                analysis.created.insert(op.create_repo.clone());
            }
            BatchOp::RenameRepo(op) => {
                analysis.reads_only = false;
                analysis.created.insert(op.to.clone());
            }
            _ => analysis.reads_only = false,
        }
    }
}

impl Client {
    /// Make every name of `wanted` lowerable in `(db, repo)`: dump an unknown
    /// repository, register unknown names. A read never needs write
    /// permission: what it may not register matches nothing.
    pub(super) async fn learn_repo(
        &self,
        db: &str,
        repo: &str,
        wanted: &[&str],
        reads_only: bool,
        next_absent: &mut u64,
    ) -> Result<Resolution, ClientError> {
        let mut moved = String::new();
        // A moved incarnation discards the cache and starts over, once.
        for _ in 0..2 {
            let cached = self
                .repo_dictionary(db, repo)
                .is_some_and(|(_, map)| map.is_populated());
            if !cached {
                self.dump_repo(db, repo).await?;
            }
            let mut missing = self.unknown_names(db, repo, wanted);
            if !missing.is_empty() && reads_only {
                // Another writer may have registered them since the dump.
                if let Fenced::Moved(message) = self.refresh_once(db, repo).await? {
                    self.forget_dictionary(db, repo);
                    moved = message;
                    continue;
                }
                missing = self.unknown_names(db, repo, wanted);
            }
            if missing.is_empty() {
                return Ok(self.resolution(db, repo, TFxMap::default()));
            }
            // A reader that was refused these names is not asked again: the
            // refresh above is what finds a name another writer registers.
            let fields = self.interner_cache().get_or_create(db, repo);
            if reads_only && missing.iter().all(|name| fields.is_refused(name)) {
                return Ok(self.absent_resolution(db, repo, &missing, next_absent));
            }
            match self.touch_once(db, repo, &missing).await {
                Ok(Fenced::Done(_)) => {
                    return Ok(self.resolution(db, repo, TFxMap::default()));
                }
                Ok(Fenced::Moved(message)) => moved = message,
                Err(ClientError::Db {
                    code,
                    message,
                    fault,
                    ..
                }) if code == "dictionary_mismatch"
                    && fault.as_ref().is_some_and(|fault| {
                        fault.code == shamir_query_types::wire::WireFaultCode::DictionaryMismatch
                            && fault.repo.is_some()
                    }) =>
                {
                    moved = message;
                }
                Err(ClientError::Db { code, .. }) if code == "access_denied" && reads_only => {
                    for name in &missing {
                        fields.note_refused(name);
                    }
                    return Ok(self.absent_resolution(db, repo, &missing, next_absent));
                }
                Err(error) => return Err(error),
            }
            self.forget_dictionary(db, repo);
        }
        Err(ClientError::not_sent(format!(
            "dictionary of repo '{repo}' (db={db}) kept changing: {moved}"
        )))
    }

    fn unknown_names<'a>(&self, db: &str, repo: &str, wanted: &[&'a str]) -> Vec<&'a str> {
        let names = RepoNames::of(self, db, repo);
        wanted
            .iter()
            .copied()
            .filter(|name| names.id_of(name).is_none())
            .collect()
    }

    /// Scopes that lower from the cache alone.
    pub(super) fn probing_scopes(&self, db: &str) -> NameScopes {
        let dictionaries = Arc::clone(self.dictionary_cache());
        let registry = Arc::clone(self.interner_cache());
        let db = db.to_owned();
        NameScopes::probing(Box::new(move |repo| {
            RepoNames::cached(&dictionaries, &registry, &db, repo)
        }))
    }

    /// `missing` lowered to ids that match nothing.
    fn absent_resolution(
        &self,
        db: &str,
        repo: &str,
        missing: &[&str],
        next_absent: &mut u64,
    ) -> Resolution {
        let mut absent = TFxMap::default();
        for name in missing {
            absent.insert((*name).to_owned(), *next_absent);
            *next_absent -= 1;
        }
        self.resolution(db, repo, absent)
    }

    fn resolution(&self, db: &str, repo: &str, absent: TFxMap<String, u64>) -> Resolution {
        Resolution {
            names: RepoNames::of(self, db, repo),
            incarnation: self.dictionary_cache().incarnation_of(db, repo),
            absent,
        }
    }
}
