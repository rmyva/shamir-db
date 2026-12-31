//! The plan of a reply.

use std::sync::Arc;

use shamir_query_types::batch::refusal::Effects;

use super::{BodyPlan, RequestPlan, RootPlan};

/// What the reply to one request is named by: the labels of its columns, its
/// nested bodies, the repositories of its operations and the dictionaries it
/// declared. It also knows what a refused request may leave on the server. A
/// copy is cheap.
///
/// The pages of a cursor are named by the plan of the request that opened it:
/// keep that plan with the cursor and use it for the replies to `fetch_next`,
/// whose own plan names no rows.
#[derive(Debug, Clone)]
pub struct ReplyPlan {
    request: Arc<RequestPlan>,
    /// The scope table of the request: repositories and dictionary instances.
    scopes: Vec<(String, [u8; 16])>,
}

impl ReplyPlan {
    pub(crate) fn new(request: Arc<RequestPlan>, scopes: Vec<(String, [u8; 16])>) -> Self {
        Self { request, scopes }
    }

    /// The database of the request, whose repositories [`WantedIds`] names. A
    /// `fetch_next` has none: it is in the plan of the request that opened the
    /// cursor.
    ///
    /// [`WantedIds`]: crate::server::WantedIds
    pub fn db(&self) -> Option<&str> {
        self.request.db.as_deref()
    }

    pub(in crate::reply) fn root(&self) -> &RootPlan {
        &self.request.root
    }

    pub(in crate::reply) fn effects(&self) -> &Effects {
        &self.request.effects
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
