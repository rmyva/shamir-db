//! What a reply asks of the dictionaries, and what the caller answers.

use shamir_collections::{TFxMap, TMap, TSet};

/// The field ids of a reply that need a name, per repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WantedIds {
    pub repos: TMap<String, RepoIds>,
}

/// The ids of one repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoIds {
    /// The dictionary instance the ids belong to: the one the request declared.
    /// `None` when it declared none.
    pub incarnation: Option<[u8; 16]>,
    pub ids: TSet<u64>,
}

/// The names the caller found for [`WantedIds`].
#[derive(Debug, Clone, Default)]
pub struct Ids {
    repos: TMap<String, IdNames>,
}

/// The names of one repository.
#[derive(Debug, Clone)]
pub struct IdNames {
    pub(super) incarnation: [u8; 16],
    names: TFxMap<u64, String>,
    /// The field that has the name of the record id.
    record_id: Option<u64>,
}

/// The member of a row that holds the record id.
pub(super) const RECORD_ID: &str = "_id";

impl Ids {
    pub fn new() -> Self {
        Self::default()
    }

    /// Give the names of `repo`. A repository that is gone is simply not given.
    pub fn insert(&mut self, repo: impl Into<String>, names: IdNames) {
        self.repos.insert(repo.into(), names);
    }

    pub(super) fn repo(&self, repo: &str) -> Option<&IdNames> {
        self.repos.get(repo)
    }
}

impl IdNames {
    /// The dictionary instance the names were read from, and the name of each
    /// id. An id without a name is left out.
    pub fn new(incarnation: [u8; 16], names: impl IntoIterator<Item = (u64, String)>) -> Self {
        let names: TFxMap<u64, String> = names.into_iter().collect();
        let record_id = names.iter().find(|(_, name)| *name == RECORD_ID);
        Self {
            incarnation,
            record_id: record_id.map(|(id, _)| *id),
            names,
        }
    }

    pub(super) fn name(&self, id: u64) -> Option<&str> {
        self.names.get(&id).map(String::as_str)
    }

    pub(super) fn record_id(&self) -> Option<u64> {
        self.record_id
    }
}
