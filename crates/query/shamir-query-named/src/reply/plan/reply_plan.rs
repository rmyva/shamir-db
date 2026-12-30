//! The plan of a reply.

use std::sync::Arc;

use super::{BodyPlan, RootPlan};

/// What the reply to one request is named by: the labels of its columns, its
/// nested bodies, the repositories of its operations and the dictionaries it
/// declared. A copy is cheap.
///
/// The pages of a cursor are named by the plan of the request that opened it:
/// keep that plan with the cursor and use it for the replies to `fetch_next`,
/// whose own plan names no rows.
#[derive(Debug, Clone)]
pub struct ReplyPlan {
    root: Arc<RootPlan>,
    /// The scope table of the request: repositories and dictionary instances.
    scopes: Vec<(String, [u8; 16])>,
}

impl ReplyPlan {
    pub(crate) fn new(root: Arc<RootPlan>, scopes: Vec<(String, [u8; 16])>) -> Self {
        Self { root, scopes }
    }

    pub(in crate::reply) fn root(&self) -> &RootPlan {
        &self.root
    }

    /// The operations of the request, when it was a batch.
    pub(in crate::reply) fn body(&self) -> Option<&BodyPlan> {
        match self.root() {
            RootPlan::Batch { body, .. } => Some(body),
            _ => None,
        }
    }

    /// The repository at a slot of the scope table.
    pub(in crate::reply) fn scope(&self, slot: u64) -> Option<&str> {
        let (repo, _) = self.scopes.get(usize::try_from(slot).ok()?)?;
        Some(repo)
    }

    /// The dictionary instance the request declared for `repo`.
    pub(in crate::reply) fn incarnation(&self, repo: &str) -> Option<[u8; 16]> {
        let mut scopes = self.scopes.iter();
        scopes.find_map(|(known, incarnation)| (known == repo).then_some(*incarnation))
    }
}
