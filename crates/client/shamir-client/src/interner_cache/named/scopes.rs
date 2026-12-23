//! The dictionary scopes a named batch is built against, and the errors such
//! a build can raise.

use std::cell::RefCell;
use std::rc::Rc;

use shamir_collections::{TFxMap, TMap};
use shamir_query_builder::batch::{Batch, BuildError};
use shamir_query_builder::ddl::CreateIndexBuildError;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::query::QueryBuildError;
use shamir_query_builder::write::BuilderError;
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::{FieldId, ReadQuery};

use crate::error::ClientError;
use crate::interner_cache::naming::{Declared, RepoNames};

/// Why the closure of a named batch could not build it. Every builder error
/// converts with `?`.
#[derive(Debug, thiserror::Error)]
pub enum NamedBuildError {
    #[error(transparent)]
    Write(#[from] BuilderError),
    #[error(transparent)]
    Query(#[from] QueryBuildError),
    #[error(transparent)]
    Dictionary(#[from] DictError),
    #[error(transparent)]
    Batch(#[from] BuildError),
    #[error(transparent)]
    Index(#[from] CreateIndexBuildError),
    #[error("{0}")]
    Other(String),
}

impl From<NamedBuildError> for ClientError {
    fn from(error: NamedBuildError) -> Self {
        ClientError::Protocol(format!("named batch build: {error}"))
    }
}

/// What the client knows about one repository for one build.
pub(super) struct Resolution {
    pub(super) names: RepoNames,
    pub(super) incarnation: Option<[u8; 16]>,
    /// Never-written names of a read, lowered to ids that match nothing.
    pub(super) absent: TFxMap<String, u64>,
}

enum Repos {
    /// First pass: record every spelling, hand out placeholder ids.
    Collect(RefCell<TMap<String, TMap<String, u64>>>),
    /// Second pass: lower to the server's ids.
    Resolve(TFxMap<String, Resolution>),
}

struct State {
    repos: Repos,
    declared: RefCell<Vec<Declared>>,
}

/// Dictionary scopes of the batch being built by name, one per repository.
/// Hand [`NameScopes::repo`] to every builder that takes a scope; see
/// [`Client::execute_named`](crate::Client::execute_named).
///
/// These scopes declare no repository to the builder: the client declares
/// every repository it lowered for, so a bare builder value is accepted.
pub struct NameScopes {
    state: Rc<State>,
}

impl NameScopes {
    fn new(repos: Repos) -> Self {
        NameScopes {
            state: Rc::new(State {
                repos,
                declared: RefCell::new(Vec::new()),
            }),
        }
    }

    pub(super) fn collecting() -> Self {
        Self::new(Repos::Collect(RefCell::new(shamir_collections::new_map())))
    }

    pub(super) fn resolving(repos: TFxMap<String, Resolution>) -> Self {
        Self::new(Repos::Resolve(repos))
    }

    /// The scope of `repo` (tables without an explicit repository are in
    /// `"main"`).
    pub fn repo(&self, repo: &str) -> Rc<dyn FieldResolver> {
        Rc::new(RepoScope {
            state: Rc::clone(&self.state),
            repo: repo.to_owned(),
        })
    }

    /// Run the batch closure of one pass.
    pub(super) fn build<F, T>(&self, build: &F) -> Result<(T, BatchRequest), NamedBuildError>
    where
        F: Fn(&mut Batch, &NameScopes) -> Result<T, NamedBuildError>,
    {
        let mut batch = Batch::new();
        let handles = build(&mut batch, self)?;
        Ok((handles, batch.try_into_request()?))
    }

    /// Repository -> spellings asked of the collecting pass.
    pub(super) fn collected(&self) -> TMap<String, Vec<String>> {
        match &self.state.repos {
            Repos::Collect(repos) => repos
                .borrow()
                .iter()
                .map(|(repo, names)| (repo.clone(), names.keys().cloned().collect()))
                .collect(),
            Repos::Resolve(_) => shamir_collections::new_map(),
        }
    }

    pub(super) fn declared(&self) -> Vec<Declared> {
        self.state.declared.borrow().clone()
    }
}

struct RepoScope {
    state: Rc<State>,
    repo: String,
}

impl FieldResolver for RepoScope {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        let id = match &self.state.repos {
            Repos::Collect(repos) => {
                let mut repos = repos.borrow_mut();
                let names = repos.entry(self.repo.clone()).or_default();
                let next = names.len() as u64 + 1;
                Some(*names.entry(name.to_owned()).or_insert(next))
            }
            Repos::Resolve(repos) => repos.get(&self.repo).and_then(|repo| {
                repo.names
                    .id_of(name)
                    .or_else(|| repo.absent.get(name).copied())
            }),
        };
        id.and_then(FieldId::new)
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }

    fn declare_labels(&self, query: &ReadQuery, labels: &[Option<String>]) {
        self.state
            .declared
            .borrow_mut()
            .push((query.clone(), labels.to_vec()));
    }
}
