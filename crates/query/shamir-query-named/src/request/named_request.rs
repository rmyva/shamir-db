//! The parsed request and its two walks.

use super::repos::{reads_only, scope_repos};
use super::{encode, Collector, Lookup, Names, Resolver, Wanted, Wire};
use crate::json::{self, Json};
use crate::lower::Lowering;
use crate::tables::tables;
use crate::NamedError;

/// A named request that passed the tables: its form is right, its field names
/// have no ids yet.
#[derive(Debug, Clone)]
pub struct NamedRequest {
    root: Json,
    scope_repos: Vec<String>,
    reads_only: bool,
    wanted: Wanted,
}

/// Parse the named JSON of one `DbRequest`.
pub fn parse(bytes: &[u8]) -> Result<NamedRequest, NamedError> {
    let root = json::parse(bytes)?;
    let mut request = NamedRequest {
        reads_only: reads_only(&root)?,
        scope_repos: scope_repos(&root)?,
        root,
        wanted: Wanted::default(),
    };
    // The same walk as `encode`, so neither sees a form the other does not.
    let collector = Collector::default();
    request.lower(&collector)?;
    let mut named = collector.into_repos();
    for repo in &request.scope_repos {
        let names = named.shift_remove(repo).unwrap_or_default();
        request.wanted.repos.insert(repo.clone(), names);
    }
    for (repo, names) in named {
        request.scope_repos.push(repo.clone());
        request.wanted.repos.insert(repo, names);
    }
    Ok(request)
}

impl NamedRequest {
    /// The request root, such as `execute` or `ping`.
    pub fn op(&self) -> &str {
        self.root
            .get("op")
            .and_then(Json::as_str)
            .unwrap_or_default()
    }

    /// The database the repositories of [`Self::wanted`] belong to.
    pub fn db(&self) -> Option<&str> {
        self.root.get("db").and_then(Json::as_str)
    }

    /// The field names to resolve, per repository.
    pub fn wanted(&self) -> &Wanted {
        &self.wanted
    }

    /// The numeric MessagePack of the request, with the scope table of the
    /// given dictionaries.
    pub fn encode(&self, names: &Names) -> Result<Vec<u8>, NamedError> {
        encode(&self.lower(&Lookup(names))?)
    }

    fn lower(&self, names: &dyn Resolver) -> Result<Wire<'_>, NamedError> {
        Lowering::new(tables()?, names, &self.scope_repos).request(&self.root, self.reads_only)
    }
}
