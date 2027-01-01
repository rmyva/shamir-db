//! What the root of a reply says of the request, read before anything is
//! written. The server answers a commit that failed with the reply of a commit,
//! and a transactional batch that was rolled back with an empty batch: only the
//! status of the transaction tells it.

use shamir_query_types::batch::refusal::Effects;
use shamir_query_types::wire::WireFaultCode;

use super::read::Fault;
use super::transaction::not_committed;
use crate::json::Place;
use crate::reply::bytes::{member, Reader};
use crate::reply::plan::is_retryable;
use crate::reply::walk::root::Walk;
use crate::reply::Outcome;
use crate::NamedError;

/// The variant of `ReplResponse` that refuses, and its member with the code.
const REPL_ERROR: u64 = 2;
const REPL_FAULT_CODE: u64 = 1;

/// A refusal with what it means for the caller.
#[derive(Debug)]
pub(in crate::reply::walk) struct Refusal {
    pub(super) fault: Fault,
    pub(in crate::reply::walk) outcome: Outcome,
    pub(super) retryable: bool,
}

/// What a reply says of the request as a whole.
#[derive(Debug)]
pub(in crate::reply::walk) struct Verdict<'b> {
    pub(in crate::reply::walk) outcome: Outcome,
    /// Set where the reply becomes an `error`: the refusal, and the transaction
    /// that was not committed.
    pub(in crate::reply::walk) error: Option<(Refusal, Option<Reader<'b>>)>,
}

impl Verdict<'_> {
    pub(in crate::reply::walk) const APPLIED: Self = Self {
        outcome: Outcome::Applied,
        error: None,
    };
}

impl Refusal {
    pub(super) fn of(fault: Fault, effects: &Effects, outer_scope_fence: bool) -> Self {
        let code = fault.known();
        let outcome =
            effects.refused_with_scope_marker(code, fault.op_trace.is_some(), outer_scope_fence);
        Self::with_outcome(fault, outcome, effects)
    }

    pub(super) fn with_outcome(fault: Fault, outcome: Outcome, effects: &Effects) -> Self {
        Self {
            retryable: is_retryable(effects, fault.known(), outcome),
            fault,
            outcome,
        }
    }
}

impl Walk<'_> {
    /// Of the reply `kind` with its payload at the reader.
    pub(in crate::reply::walk) fn verdict<'b>(
        &self,
        kind: &str,
        mut payload: Reader<'b>,
        at: &Place<'_>,
    ) -> Result<Verdict<'b>, NamedError> {
        let effects = self.plan.effects();
        let transaction = match kind {
            "error" => {
                let fault = Fault::read(&mut payload, at)?;
                let outer_scope_fence = fault.known() == Some(WireFaultCode::DictionaryMismatch)
                    && fault.repo.is_some();
                let refusal = Refusal::of(fault, effects, outer_scope_fence);
                return Ok(Verdict {
                    outcome: refusal.outcome,
                    error: Some((refusal, None)),
                });
            }
            // These have a form of their own, which says that they failed.
            "as_of_visibility_timeout" => {
                let fault = member(payload, 0, at)?;
                return Ok(Verdict {
                    outcome: match fault {
                        Some(mut fault) => {
                            let fault = Fault::read(&mut fault, at)?;
                            let outer_scope_fence = fault.known()
                                == Some(WireFaultCode::DictionaryMismatch)
                                && fault.repo.is_some();
                            Refusal::of(fault, effects, outer_scope_fence).outcome
                        }
                        None => effects.without_reply(),
                    },
                    error: None,
                });
            }
            "repl" => return self.verdict_of_repl(payload, at),
            "tx_committed" => member(payload, 0, at)?,
            // {0: response}, and the transaction is member 5 of the response.
            "batch" | "tx_batch" => match member(payload, 0, at)? {
                Some(response) => member(response, 5, at)?,
                None => None,
            },
            _ => None,
        };
        let refusal = match transaction {
            Some(transaction) => not_committed(transaction, effects, at)?,
            None => None,
        };
        Ok(Verdict {
            outcome: refusal
                .as_ref()
                .map_or(Outcome::Applied, |refusal| refusal.outcome),
            error: refusal.map(|refusal| (refusal, transaction)),
        })
    }

    /// Of a follower, whose leader refuses in a form of its own.
    fn verdict_of_repl<'b>(
        &self,
        mut payload: Reader<'b>,
        at: &Place<'_>,
    ) -> Result<Verdict<'b>, NamedError> {
        payload.map_len(at)?;
        let mut outcome = Outcome::Applied;
        if payload.number(at)? == REPL_ERROR {
            let code = match member(payload, REPL_FAULT_CODE, at)? {
                Some(mut code) => WireFaultCode::from_number(code.number(at)?),
                None => None,
            };
            outcome = self.plan.effects().refused(code, false);
        }
        Ok(Verdict {
            outcome,
            error: None,
        })
    }
}
