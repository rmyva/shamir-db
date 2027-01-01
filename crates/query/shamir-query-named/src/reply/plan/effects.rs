//! The plan of a request as the shared rule of refusals reads it
//! (`shamir_query_types::batch::refusal`), and whether the request may be sent
//! again.

use shamir_query_types::batch::refusal::{Body, Effects, Operation, Outcome};
use shamir_query_types::wire::WireFaultCode;

use super::codes::RETRYABLE;
use super::{BodyPlan, OpKind};

/// What the batch may leave behind, `in_tx` when it runs in a transaction that is
/// open.
pub(crate) fn effects_of_batch(plan: &BodyPlan, in_tx: bool) -> Effects {
    Effects::of_batch(&body_of(plan), in_tx)
}

fn body_of(plan: &BodyPlan) -> Body {
    let operations = plan.ops.iter().map(|op| match &op.kind {
        OpKind::Batch(body) => Operation::Batch(body_of(body)),
        OpKind::Loop(body) => Operation::Loop(body_of(body)),
        _ => Operation::One(op.op, op.deed),
    });
    Body {
        operations: operations.collect(),
        transactional: plan.transactional,
    }
}

/// Whether the same request can succeed later, with nothing else done for it.
pub(in crate::reply) fn is_retryable(
    effects: &Effects,
    code: Option<WireFaultCode>,
    outcome: Outcome,
) -> bool {
    let Some(code) = code.filter(|code| RETRYABLE.contains(code)) else {
        return false;
    };
    (outcome == Outcome::NotApplied || effects.is_repeatable()) && effects.stays_valid(code)
}
