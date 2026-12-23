//! A batch lowered by name, and its named reply.

use shamir_query_builder::batch::Handle;
use shamir_query_types::batch::{BatchRequest, BatchResponse};

use crate::client::subscription::CheckedSlot;
use crate::error::ClientError;
use crate::interner_cache::naming::{Absent, NamePlan, NamedSubscription, Pins, SlotPlan};
use crate::Client;

/// What the client keeps to name the reply of one batch.
#[derive(Debug)]
pub(super) struct ReplyNames {
    pub(super) db: String,
    pub(super) plan: NamePlan,
    pub(super) repos: Vec<String>,
    /// Repositories in scope-table order (reflective keys name them by slot).
    pub(super) scope_repos: Vec<String>,
    pub(super) absent: Absent,
    /// Incarnations the request declared: the reply's ids belong to them.
    pub(super) pinned: Pins,
}

/// A batch lowered by name, ready to send; see
/// [`Client::prepare_named`].
#[derive(Debug)]
pub struct NamedBatch<T> {
    pub(super) request: BatchRequest,
    pub(super) names: ReplyNames,
    pub(super) handles: T,
}

impl<T> NamedBatch<T> {
    /// The numeric request, for a send path other than
    /// [`Client::execute_named`]; name its reply with
    /// [`Client::name_response`].
    pub fn request(&self) -> &BatchRequest {
        &self.request
    }

    /// What the build closure returned.
    pub fn handles(&self) -> &T {
        &self.handles
    }
}

/// Reply of [`Client::execute_named`].
#[derive(Debug)]
pub struct NamedReply<T> {
    /// Rows keyed by names; read them with `BatchResponseExt`.
    pub response: BatchResponse,
    /// Checked subscription grants, as from `execute_with_grants`.
    pub grants: Vec<CheckedSlot>,
    /// What the build closure returned (usually the op handles).
    pub handles: T,
    pub(super) names: ReplyNames,
}

impl Client {
    /// The live subscription granted to the subscribe op `handle` of `reply`,
    /// with its pushed rows keyed by names.
    pub fn named_subscription<T>(
        &self,
        reply: &NamedReply<T>,
        handle: &Handle,
    ) -> Result<NamedSubscription<'_>, ClientError> {
        let plan = match reply.names.plan.slots.get(&handle.slot()) {
            Some(SlotPlan::Subscribe(plan)) => plan.clone(),
            _ => {
                return Err(ClientError::Protocol(format!(
                    "op slot {} is not a top-level subscribe of this batch",
                    handle.slot()
                )))
            }
        };
        let sub_id = reply
            .grants
            .iter()
            .find(|granted| granted.slot.0 == handle.slot())
            .and_then(|granted| granted.grant.sub())
            .ok_or_else(|| {
                ClientError::Protocol(format!(
                    "the server granted no subscription for op slot {}",
                    handle.slot()
                ))
            })?;
        Ok(NamedSubscription::new(
            self,
            reply.names.db.clone(),
            sub_id,
            plan,
            reply.names.pinned.clone(),
        ))
    }
}
