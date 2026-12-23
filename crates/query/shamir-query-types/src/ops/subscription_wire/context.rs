//! Context-aware, request-directed grant slot reading for Batch /
//! TxBatch results.
//!
//! The grant union (tags 9 / 10) is only meaningful at designated
//! result-value slots: the caller knows WHICH alias was a subscribe or
//! unsubscribe op and WHAT id/count was requested. This module keeps
//! that type evidence until the payload is checked: raw value-slot
//! bytes are decoded strictly as a [`SubscriptionResultValue`], then
//! validated against an [`ExpectedGrant`]. Anything else — a data
//! lookalike (`{sub: 7}` row data), a named substitute, a
//! `Call`/row-value map, a wrong-tag union, a sources-count or
//! sub-id mismatch — is refused, never silently reinterpreted. Nested
//! `Batch`/`ForEach` result maps/lists are projected by their callers
//! carrying the request path; no handle is recognised below the
//! top-level slot. Alias/path must survive unordered map members, so
//! the context is supplied by the caller, not derived from the wire
//! order.

use super::error::SubscriptionWireError;
use super::grant::{decode_grant, SubscribeGrant, SubscriptionResultValue};

/// The request-directed expectation for one designated alias's value
/// slot, captured from the executed batch op before decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpectedGrant {
    /// The alias executed a live subscribe: expect tag 9 with this
    /// validated sources count.
    Subscribe {
        /// Sources the subscription was validated against; must match.
        sources_count: u64,
    },
    /// The alias executed an unsubscribe: expect tag 10 echoing this
    /// ORIGINAL unsigned id.
    Unsubscribe {
        /// The original `u64` id the request asked to remove.
        sub_id: u64,
    },
}

/// The strict grant view of one executed alias: the raw slot bytes and
/// the expectation derived from the executed op. Constructing this
/// value is the ONLY way a slot becomes grant-shaped — lookalike data
/// never enters through a generic decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSlot<'a> {
    /// The alias this slot belongs to (request path kept alongside).
    pub alias: &'a str,
    /// Raw `results[alias].value` bytes (named for legacy slots, typed
    /// for the new numeric contract).
    pub raw: &'a [u8],
    /// The expectation captured from the executed op.
    pub expected: ExpectedGrant,
}

impl<'a> GrantSlot<'a> {
    /// Bind an alias's raw value bytes to its request-directed
    /// expectation.
    pub fn new(alias: &'a str, raw: &'a [u8], expected: ExpectedGrant) -> Self {
        Self {
            alias,
            raw,
            expected,
        }
    }

    /// Decode and check the slot. Returns the typed grant only when the
    /// tag, marker and expectation (count / id) all match; otherwise a
    /// [`SubscriptionWireError`] names the mismatch.
    pub fn read(self) -> Result<CheckedGrant, SubscriptionWireError> {
        let value = decode_grant(self.raw)?;
        check_grant(self.expected, &value).map_err(|error| {
            SubscriptionWireError::ExpectationMismatch(match &error {
                SubscriptionWireError::InvalidValue(text) => text,
                _ => "slot is not the expected grant shape",
            })
        })?;
        Ok(match value {
            SubscriptionResultValue::Subscribe(grant) => CheckedGrant::Subscribe(grant),
            SubscriptionResultValue::Unsubscribe(grant) => CheckedGrant::Unsubscribe(grant),
        })
    }
}

/// A grant that has been decoded AND checked against the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckedGrant {
    /// Activated or per-alias-refused subscribe grant (tag 9).
    Subscribe(SubscribeGrant),
    /// Unsubscribe acknowledgement echoing the original id (tag 10).
    Unsubscribe(super::grant::UnsubscribeGrant),
}

impl CheckedGrant {
    /// The assigned subscription id; `None` on a per-alias cap refusal
    /// and for unsubscribe acknowledgements.
    pub fn sub(&self) -> Option<u64> {
        match self {
            Self::Subscribe(grant) => grant.sub,
            Self::Unsubscribe(_) => None,
        }
    }

    /// The echoed original unsubscribe id; `None` for subscribe grants.
    pub fn unsubscribed_sub_id(&self) -> Option<u64> {
        match self {
            Self::Subscribe(_) => None,
            Self::Unsubscribe(grant) => Some(grant.sub_id),
        }
    }
}

/// Check a decoded slot-qualified grant against the executed op's
/// expectation: kind, sources count and original unsubscribe id must
/// match exactly; a per-alias refusal must carry an error and no id.
pub fn check_grant(
    expected: ExpectedGrant,
    value: &SubscriptionResultValue,
) -> Result<(), SubscriptionWireError> {
    match (&expected, value) {
        (ExpectedGrant::Subscribe { sources_count }, SubscriptionResultValue::Subscribe(grant)) => {
            if grant.sources_count != *sources_count {
                return Err(SubscriptionWireError::InvalidValue(
                    "grant sources_count does not match the executed op",
                ));
            }
            if grant.sub.is_none() && grant.error.is_none() {
                return Err(SubscriptionWireError::InvalidValue(
                    "an executed subscribe grant must activate or refuse",
                ));
            }
            Ok(())
        }
        (ExpectedGrant::Subscribe { .. }, SubscriptionResultValue::Unsubscribe(_)) => Err(
            SubscriptionWireError::InvalidValue("expected a subscribe grant, found tag 10"),
        ),
        (ExpectedGrant::Unsubscribe { sub_id }, SubscriptionResultValue::Unsubscribe(grant)) => {
            if grant.sub_id != *sub_id {
                return Err(SubscriptionWireError::InvalidValue(
                    "unsubscribe grant does not echo the requested id",
                ));
            }
            Ok(())
        }
        (ExpectedGrant::Unsubscribe { .. }, SubscriptionResultValue::Subscribe(_)) => Err(
            SubscriptionWireError::InvalidValue("expected an unsubscribe grant, found tag 9"),
        ),
    }
}
