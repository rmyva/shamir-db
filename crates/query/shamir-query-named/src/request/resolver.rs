//! The two answers to a field name: remember it, or look its id up.

use std::cell::RefCell;

use shamir_collections::TMap;

use super::{NameUse, Names, RepoNames, Wanted};
use crate::json::{clip, Place};
use crate::{NamedError, NamedErrorKind};

/// The id no dictionary issues: a name nobody has written, in a read
/// (`dictionary-cache.ts`: `NEVER_ISSUED_FIELD_ID`). Further such names of a
/// repository count down from it, in the order of the names as there: one id for
/// two names would be one column or one key twice, which the decoder refuses.
const NEVER_ISSUED: u64 = u64::MAX;

/// Longest name a dictionary takes, in bytes.
const MAX_NAME_BYTES: usize = 256;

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

/// Collects the names and hands out ids that are never sent. They differ
/// within a repository, so that the request can be decoded with them.
///
/// The names are the caller's and `THasher` is not seeded (ruling RU8). What
/// bounds a crafted collision here is the parser: one text of 16 MiB with at
/// most `MAX_REQUEST_VALUES` names in all, not the 1,000 entries of a batch.
#[derive(Debug, Default)]
pub(crate) struct Collector {
    repos: RefCell<TMap<String, TMap<String, NameUse>>>,
}

impl Collector {
    pub(crate) fn into_repos(self) -> TMap<String, TMap<String, NameUse>> {
        self.repos.into_inner()
    }

    /// The number of `name` among those of `repo`, from 1.
    fn remember(&self, repo: &str, name: &str, usage: NameUse) -> u64 {
        let mut repos = self.repos.borrow_mut();
        let index = match repos.get_index_of(repo) {
            Some(index) => index,
            None => repos.insert_full(repo.to_owned(), TMap::default()).0,
        };
        let names = &mut repos[index];
        let index = match names.get_full_mut(name) {
            Some((index, _, known)) => {
                *known = usage.max(*known);
                index
            }
            None => names.insert_full(name.to_owned(), usage).0,
        };
        index as u64 + 1
    }
}

/// Whether a dictionary takes this name: the rule of
/// `Interner::validate_registration_name`, which a test compares.
fn registrable(name: &str) -> bool {
    !name.is_empty() && name != "*" && !name.contains('\0') && name.len() <= MAX_NAME_BYTES
}

impl Resolver for Collector {
    fn field(
        &self,
        repo: &str,
        name: &str,
        usage: NameUse,
        at: &Place<'_>,
    ) -> Result<u64, NamedError> {
        if usage == NameUse::Write && !registrable(name) {
            return Err(at.refuse(format!(
                "{:?} cannot name a field: a name has 1 to {MAX_NAME_BYTES} bytes, no NUL and \
                 is not \"*\"",
                clip(name)
            )));
        }
        Ok(self.remember(repo, name, usage))
    }

    fn note(&self, repo: &str, name: &str, usage: NameUse) {
        self.remember(repo, name, usage);
    }

    fn incarnation(&self, _: &str) -> Option<[u8; 16]> {
        Some([0; 16])
    }
}

/// Looks the names up in what the caller resolved.
#[derive(Debug)]
pub(crate) struct Lookup<'n> {
    names: &'n Names,
    /// The names of a request nobody has written, per repository, in order.
    absent: TMap<&'n str, Vec<&'n str>>,
}

impl<'n> Lookup<'n> {
    /// `wanted` is what the request with these `names` asks for.
    pub(crate) fn new(names: &'n Names, wanted: &'n Wanted) -> Self {
        let absent = wanted.repos.iter().filter_map(|(repo, asked)| {
            let known = &names.repo(repo)?.ids;
            let asked = asked.keys().map(String::as_str);
            let mut absent: Vec<&str> = asked.filter(|name| !known.contains_key(*name)).collect();
            absent.sort_unstable();
            Some((repo.as_str(), absent))
        });
        Self {
            names,
            absent: absent.collect(),
        }
    }

    /// The place of `name` among the names nobody has written.
    fn absent(&self, repo: &str, name: &str) -> u64 {
        let names = self.absent.get(repo).map_or(&[][..], Vec::as_slice);
        names.partition_point(|known| *known < name) as u64
    }
}

impl Resolver for Lookup<'_> {
    fn field(
        &self,
        repo: &str,
        name: &str,
        usage: NameUse,
        at: &Place<'_>,
    ) -> Result<u64, NamedError> {
        let refuse = |message: String| at.fail(NamedErrorKind::Name, message);
        let known: &RepoNames = self.names.repo(repo).ok_or_else(|| {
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
            None if usage == NameUse::Read => Ok(NEVER_ISSUED - self.absent(repo, name)),
            None => Err(refuse(format!(
                "field {:?} of repository {:?} is not registered",
                clip(name),
                clip(repo)
            ))),
        }
    }

    fn note(&self, _: &str, _: &str, _: NameUse) {}

    fn incarnation(&self, repo: &str) -> Option<[u8; 16]> {
        self.names.incarnation(repo)
    }
}
