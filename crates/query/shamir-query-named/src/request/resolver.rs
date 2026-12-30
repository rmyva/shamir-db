//! The two answers to a field name: remember it, or look its id up.

use std::cell::RefCell;

use shamir_collections::TMap;

use super::{NameUse, Names, RepoNames};
use crate::json::{clip, Place};
use crate::{NamedError, NamedErrorKind};

/// The id no dictionary issues: a name nobody has written, in a read
/// (`dictionary-cache.ts`: `NEVER_ISSUED_FIELD_ID`).
const NEVER_ISSUED: u64 = u64::MAX;

/// How the walk over a request turns names into ids.
pub(crate) trait Resolver {
    /// The id of `name` in `repo`.
    fn field(
        &self,
        repo: &str,
        name: &str,
        usage: NameUse,
        at: &Place<'_>,
    ) -> Result<u64, NamedError>;

    /// A name the server looks for that no part of the request carries.
    fn note(&self, repo: &str, name: &str, usage: NameUse);

    /// The dictionary instance of `repo`, if it has one.
    fn incarnation(&self, repo: &str) -> Option<[u8; 16]>;
}

/// Collects the names and hands out ids that are never sent.
#[derive(Debug, Default)]
pub(crate) struct Collector {
    repos: RefCell<TMap<String, TMap<String, NameUse>>>,
}

impl Collector {
    pub(crate) fn into_repos(self) -> TMap<String, TMap<String, NameUse>> {
        self.repos.into_inner()
    }
}

impl Resolver for Collector {
    fn field(
        &self,
        repo: &str,
        name: &str,
        usage: NameUse,
        _: &Place<'_>,
    ) -> Result<u64, NamedError> {
        self.note(repo, name, usage);
        Ok(1)
    }

    fn note(&self, repo: &str, name: &str, usage: NameUse) {
        let mut repos = self.repos.borrow_mut();
        if !repos.contains_key(repo) {
            repos.insert(repo.to_owned(), TMap::default());
        }
        let Some(names) = repos.get_mut(repo) else {
            return;
        };
        match names.get_mut(name) {
            Some(known) => *known = usage.max(*known),
            None => {
                names.insert(name.to_owned(), usage);
            }
        }
    }

    fn incarnation(&self, _: &str) -> Option<[u8; 16]> {
        Some([0; 16])
    }
}

/// Looks the names up in what the caller resolved.
#[derive(Debug)]
pub(crate) struct Lookup<'n>(pub(crate) &'n Names);

impl Resolver for Lookup<'_> {
    fn field(
        &self,
        repo: &str,
        name: &str,
        usage: NameUse,
        at: &Place<'_>,
    ) -> Result<u64, NamedError> {
        let refuse = |message: String| at.fail(NamedErrorKind::Name, message);
        let known: &RepoNames = self.0.repo(repo).ok_or_else(|| {
            refuse(format!(
                "repository {:?} has no dictionary, so its field names have no ids",
                clip(repo)
            ))
        })?;
        match known.ids.get(name) {
            Some(0) => Err(refuse(format!(
                "field {:?} of repository {:?} was given the id 0",
                clip(name),
                clip(repo)
            ))),
            Some(id) => Ok(*id),
            None if usage == NameUse::Read => Ok(NEVER_ISSUED),
            None => Err(refuse(format!(
                "field {:?} of repository {:?} is not registered",
                clip(name),
                clip(repo)
            ))),
        }
    }

    fn note(&self, _: &str, _: &str, _: NameUse) {}

    fn incarnation(&self, repo: &str) -> Option<[u8; 16]> {
        self.0.repo(repo).map(|names| names.incarnation)
    }
}
