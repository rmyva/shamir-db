//! What a request asks of the dictionaries, and what the caller answers.

use shamir_collections::TMap;

/// What becomes of a name that has no id yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameUse {
    /// Only operations that read have it: an unknown name matches nothing.
    Read,
    /// The name has to exist: the caller registers it under the rights of the
    /// user before [`NamedRequest::encode`](crate::server::NamedRequest::encode).
    Write,
}

/// The field names of a request, per repository of its database. The order of
/// the repositories is that of the scope table; one that is listed without
/// names still has to be declared when it has a dictionary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    pub repos: TMap<String, TMap<String, NameUse>>,
}

/// The dictionaries the caller resolved for one request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    repos: TMap<String, RepoNames>,
}

/// The dictionary of one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoNames {
    pub(super) incarnation: [u8; 16],
    pub(super) ids: TMap<String, u64>,
}

impl Names {
    pub fn new() -> Self {
        Self::default()
    }

    /// Give the dictionary of `repo`. A repository that does not exist is
    /// simply not given.
    pub fn insert(&mut self, repo: impl Into<String>, names: RepoNames) {
        self.repos.insert(repo.into(), names);
    }

    pub(super) fn repo(&self, repo: &str) -> Option<&RepoNames> {
        self.repos.get(repo)
    }

    /// The dictionary instance of `repo`, if it was given.
    pub(super) fn incarnation(&self, repo: &str) -> Option<[u8; 16]> {
        self.repo(repo).map(|names| names.incarnation)
    }
}

impl RepoNames {
    /// The dictionary instance the ids belong to, and the ids of the names. A
    /// name without an id is left out.
    pub fn new(incarnation: [u8; 16], ids: impl IntoIterator<Item = (String, u64)>) -> Self {
        Self {
            incarnation,
            ids: ids.into_iter().collect(),
        }
    }
}
