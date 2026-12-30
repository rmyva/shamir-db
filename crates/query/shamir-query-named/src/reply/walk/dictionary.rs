//! The names of the field ids of one repository.

use std::cell::RefCell;

use crate::json::{clip, Place};
use crate::reply::ids::{IdNames, Ids, WantedIds};
use crate::reply::{OpPlan, ReplyPlan};
use crate::{NamedError, NamedErrorKind};

/// What becomes of the ids in this pass.
#[derive(Debug, Clone, Copy)]
pub(super) enum Source<'w> {
    /// They are collected.
    Wanted(&'w RefCell<WantedIds>),
    /// They get the names the caller found.
    Given(&'w Ids),
}

/// The dictionary of one repository.
#[derive(Debug, Clone, Copy)]
pub(super) struct Dictionary<'w> {
    repo: &'w str,
    /// The instance the request declared.
    declared: Option<[u8; 16]>,
    names: Names<'w>,
}

#[derive(Debug, Clone, Copy)]
enum Names<'w> {
    Wanted(&'w RefCell<WantedIds>),
    Given(&'w IdNames),
    /// The caller gave those of another instance.
    Foreign([u8; 16]),
    Missing,
}

/// What a value belongs to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Scope<'w> {
    /// The operation of the request that is answered.
    pub(super) op: Option<&'w OpPlan>,
    pub(super) dictionary: Dictionary<'w>,
}

impl<'w> Dictionary<'w> {
    pub(super) fn of(source: Source<'w>, plan: &ReplyPlan, repo: &'w str) -> Self {
        let declared = plan.incarnation(repo);
        let names = match source {
            Source::Wanted(wanted) => Names::Wanted(wanted),
            Source::Given(ids) => match ids.repo(repo) {
                None => Names::Missing,
                Some(given) if declared.is_some_and(|known| known != given.incarnation) => {
                    Names::Foreign(given.incarnation)
                }
                Some(given) => Names::Given(given),
            },
        };
        Self {
            repo,
            declared,
            names,
        }
    }

    /// The name of a field, or a refusal: a number never takes its place.
    pub(super) fn name(&self, id: u64, at: &Place<'_>) -> Result<&'w str, NamedError> {
        if id == 0 {
            return Err(at.refuse("the reply has the field id 0, which no dictionary issues"));
        }
        self.known(id).ok_or_else(|| {
            let repo = clip(self.repo);
            let declared = self.declared.as_ref();
            let mut kind = NamedErrorKind::Name;
            let message = match self.names {
                Names::Foreign(given) => {
                    kind = NamedErrorKind::Replaced;
                    format!(
                        "field id {id} of repository {repo:?} belongs to the incarnation {}, and \
                         the names given are those of {}: the repository was replaced",
                        shown(declared),
                        shown(Some(&given))
                    )
                }
                Names::Given(given) => format!(
                    "field id {id} has no name in repository {repo:?}, incarnation {}",
                    shown(declared.or(Some(&given.incarnation)))
                ),
                _ => format!(
                    "no names were given for repository {repo:?}, incarnation {}, whose field id \
                     {id} is in the reply",
                    shown(declared)
                ),
            };
            at.fail(kind, message)
        })
    }

    /// The name of a field, if there is one: a refused request is reported also
    /// when its field cannot be named.
    pub(super) fn known(&self, id: u64) -> Option<&'w str> {
        match self.names {
            _ if id == 0 => None,
            Names::Wanted(wanted) => {
                let mut wanted = wanted.borrow_mut();
                match wanted.repos.get_mut(self.repo) {
                    Some(repo) => {
                        repo.ids.insert(id);
                    }
                    None => {
                        let repo = wanted.repos.entry(self.repo.to_owned()).or_default();
                        repo.incarnation = self.declared;
                        repo.ids.insert(id);
                    }
                }
                Some("")
            }
            Names::Given(names) => names.name(id),
            Names::Foreign(_) | Names::Missing => None,
        }
    }

    /// The field that has the name of the record id.
    pub(super) fn record_id(&self) -> Option<u64> {
        match self.names {
            Names::Given(names) => names.record_id(),
            _ => None,
        }
    }
}

/// An incarnation as a message shows it.
fn shown(incarnation: Option<&[u8; 16]>) -> String {
    match incarnation {
        Some(bytes) => bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        None => "the request did not declare".to_owned(),
    }
}
