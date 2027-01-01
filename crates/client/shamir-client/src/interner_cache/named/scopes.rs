//! The dictionary scopes a named batch is built against, and the errors such
//! a build can raise.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use shamir_collections::{TFxMap, TMap};
use shamir_query_builder::batch::{Batch, BuildError};
use shamir_query_builder::ddl::CreateIndexBuildError;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::query::QueryBuildError;
use shamir_query_builder::write::BuilderError;
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::{FieldId, ReadQuery, ScopeTable};

use crate::error::ClientError;
use crate::interner_cache::naming::{Declared, RepoNames};

/// Why the closure of a named batch could not build it. Every builder error
/// converts with `?`.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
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
        ClientError::not_sent(format!("named batch build: {error}"))
    }
}

/// What the client knows about one repository for one build.
#[derive(Clone)]
pub(super) struct Resolution {
    pub(super) names: RepoNames,
    pub(super) incarnation: Option<[u8; 16]>,
    /// Never-written names of a read, lowered to ids that match nothing.
    pub(super) absent: TFxMap<String, u64>,
}

/// What the cache holds of a repository when a build first reaches it.
pub(super) type Lookup = Box<dyn Fn(&str) -> Option<(RepoNames, [u8; 16])>>;

/// Ids of names the cache lacks: apart from each other and from real ids.
const PLACEHOLDER: u64 = 1 << 62;

struct Probed {
    cached: Option<(RepoNames, [u8; 16])>,
    names: TMap<String, u64>,
}

struct Probe {
    lookup: Lookup,
    repos: RefCell<TMap<String, Probed>>,
    missed: Cell<bool>,
    /// #2747 — test-only count of `repo` key allocations; a repeated lookup
    /// of an already-probed repo must not allocate a new key.
    #[cfg(test)]
    key_copies: Cell<usize>,
}

impl Probe {
    fn require(&self, repo: &str, name: Option<&str>) -> Option<u64> {
        let mut repos = self.repos.borrow_mut();
        let probed = match repos.get_mut(repo) {
            Some(probed) => probed,
            None => {
                #[cfg(test)]
                self.key_copies.set(self.key_copies.get() + 1);
                repos.entry(repo.to_owned()).or_insert_with(|| Probed {
                    cached: (self.lookup)(repo),
                    names: shamir_collections::new_map(),
                })
            }
        };
        if probed.cached.is_none() {
            self.missed.set(true);
        }
        let name = name?;
        if let Some(id) = probed.names.get(name) {
            return Some(*id);
        }
        let known = probed
            .cached
            .as_ref()
            .and_then(|(names, _)| names.id_of(name));
        let id = known.unwrap_or_else(|| {
            self.missed.set(true);
            PLACEHOLDER + probed.names.len() as u64
        });
        probed.names.insert(name.to_owned(), id);
        Some(id)
    }
}

enum Repos {
    /// First pass: lower from the cache and record every spelling.
    Probe(Probe),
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
/// A scope is pass-scoped: it is valid for the one `execute_named` pass it
/// was asked in and must not be kept across passes. `field` returns `Ok`
/// for a name the cache does not know yet — a temporary first-pass id, or,
/// on the resolving pass, an id of a never-written read name that matches
/// nothing — so `Ok` does not prove the field is published.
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

    pub(super) fn probing(lookup: Lookup) -> Self {
        Self::new(Repos::Probe(Probe {
            lookup,
            repos: RefCell::new(shamir_collections::new_map()),
            missed: Cell::new(false),
            #[cfg(test)]
            key_copies: Cell::new(0),
        }))
    }

    /// #2747 — test-only: how many owned repo keys `require` allocated so
    /// far. A repeated lookup of an already-probed repo must not add one.
    #[cfg(test)]
    pub(super) fn repo_key_copies(&self) -> usize {
        match &self.state.repos {
            Repos::Probe(probe) => probe.key_copies.get(),
            Repos::Resolve(_) => 0,
        }
    }

    /// Ask the first pass for `repo`, and for `name` in it, as a builder would.
    pub(super) fn require(&self, repo: &str, name: Option<&str>) {
        if let Repos::Probe(probe) = &self.state.repos {
            probe.require(repo, name);
        }
    }

    /// The repositories of the first pass, when the cache knew everything it
    /// asked for: what was built is then final.
    pub(super) fn resolved(&self) -> Option<TFxMap<String, Resolution>> {
        let Repos::Probe(probe) = &self.state.repos else {
            return None;
        };
        if probe.missed.get() {
            return None;
        }
        probe
            .repos
            .borrow()
            .iter()
            .map(|(repo, probed)| {
                let (names, incarnation) = probed.cached.clone()?;
                let resolution = Resolution {
                    names,
                    incarnation: Some(incarnation),
                    absent: TFxMap::default(),
                };
                Some((repo.clone(), resolution))
            })
            .collect()
    }

    pub(super) fn resolving(repos: TFxMap<String, Resolution>) -> Self {
        Self::new(Repos::Resolve(repos))
    }

    /// The scope of `repo` (tables without an explicit repository are in
    /// `"main"`); pass-scoped, see [`NameScopes`].
    ///
    /// #2746 — `field` on the returned scope lowers spellings FOR THIS
    /// BUILD ONLY. In the first pass an unknown name yields a temporary
    /// placeholder id (the batch is rebuilt once the names are learned);
    /// in the second pass a never-written name may lower to a synthetic id
    /// that matches nothing. `Ok(FieldId)` therefore does not certify that
    /// the field is published, and ids must not be compared or kept
    /// across passes.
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
            Repos::Probe(probe) => probe
                .repos
                .borrow()
                .iter()
                .map(|(repo, probed)| (repo.clone(), probed.names.keys().cloned().collect()))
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
            Repos::Probe(probe) => probe.require(&self.repo, Some(name)),
            Repos::Resolve(repos) => repos.get(&self.repo).and_then(|repo| {
                repo.names
                    .id_of(name)
                    .or_else(|| repo.absent.get(name).copied())
            }),
        };
        id.and_then(FieldId::new)
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }

    /// None: the client declares the repository. It is asked for here, because
    /// rules out of a schema that was read hold ids and ask for no name.
    fn scope_tables(&self) -> Vec<ScopeTable> {
        if let Repos::Probe(probe) = &self.state.repos {
            probe.require(&self.repo, None);
        }
        Vec::new()
    }

    fn declare_labels(&self, query: &ReadQuery, labels: &[Option<String>]) {
        self.state
            .declared
            .borrow_mut()
            .push((query.clone(), labels.to_vec()));
    }
}
