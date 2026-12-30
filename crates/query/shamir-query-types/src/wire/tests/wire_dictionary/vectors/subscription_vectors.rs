//! Round SW6a (registry lane, #459): the dispatch tables of the numeric
//! subscription path (report 451 §2), split out of `vector_tests.rs` to
//! keep that file within its 1000-line budget.
//!
//! Exact bytes are pinned by the lane-1 oracles
//! (`ops/subscription_wire/tests/`) that these rows transcribe:
//!
//! - ACCEPT: the slot-qualified grant union (tags 9/10 over the reserved
//!   record-only hole 0..=8), its two member grants, the inner data union
//!   (including the absent-vs-present-nil value forms), the member rows
//!   and the outer push root with its five kinds.
//! - REJECT: every refusal rides the SAME strict `wire_decode` entry as
//!   the accepts, and all of these are the strict codec's `Decode` class:
//!   the visitors raise plain serde custom/invalid-type errors (no
//!   identifier site), and trailing bytes stay `Decode`. The
//!   string/signed FIELD-KEY refusals stay in the lane-1 refusal oracle
//!   (`refusal_tests.rs`): under `next_key::<u64>` a string or signed map
//!   key is the `TypeMismatch`/invalid-type `Decode` class in Rust while
//!   the TS identifier reader names `invalid-identifier`, so the shared
//!   corpus deliberately keeps only divergence-free classes.
//!
//! The typed-error classifier restates the four shared classes over the
//! public `StrictIdsError` variants exactly like `vector_tests.rs` (that
//! module is private to `wire::codec::tests`), so the fn-pointer table
//! shapes match without widening any sibling visibility.

use serde::de::DeserializeOwned;

use crate::ops::subscription_wire::{
    decode_subscription_data, ReactiveError, SubscribeGrant, SubscriptionData,
    SubscriptionKeyRecord, SubscriptionPush, SubscriptionRecord, SubscriptionResultValue,
    SubscriptionWireError, UnsubscribeGrant,
};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

/// Typed-error classes of the shared contract; identical to the
/// `vector_tests.rs` restatement, which now imports them from here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) enum Expected {
    InvalidIdentifier,
    InvalidShape,
    MultipleEntries,
    Decode,
}

fn matches<E>(error: &StrictIdsError<E>, expected: Expected) -> bool {
    matches!(
        (error, expected),
        (
            StrictIdsError::InvalidIdentifier,
            Expected::InvalidIdentifier
        ) | (StrictIdsError::InvalidShape, Expected::InvalidShape)
            | (StrictIdsError::MultipleEntries, Expected::MultipleEntries)
            | (StrictIdsError::Decode(_), Expected::Decode)
    )
}

fn classify<E>(error: &StrictIdsError<E>) -> Option<Expected> {
    [
        Expected::InvalidIdentifier,
        Expected::InvalidShape,
        Expected::MultipleEntries,
        Expected::Decode,
    ]
    .into_iter()
    .find(|&expected| matches(error, expected))
}

/// What a codec made of one value.
pub(in crate::wire::tests::wire_dictionary) struct Roundtrip {
    /// The value encoded again.
    pub(in crate::wire::tests::wire_dictionary) bytes: Vec<u8>,
    /// The `Debug` text of the decoded value, which has the member names.
    pub(in crate::wire::tests::wire_dictionary) debug: String,
}

/// Same fn-pointer shapes as the core tables (`vector_tests.rs`).
pub(in crate::wire::tests::wire_dictionary) type RoundtripFn =
    fn(&[u8]) -> Result<Roundtrip, String>;
pub(in crate::wire::tests::wire_dictionary) type ObserveFn = fn(&[u8]) -> Option<Expected>;

/// QueryResult CALL roundtrip: the generic [`roundtrip`] cannot pass through
/// a decoded `QueryResultValue::Unresolved` (its serializer refuses
/// unresolved values), so a present value slot resolves with the
/// request-directed CALL role before the exact-bytes re-encode.
pub(in crate::wire::tests::wire_dictionary) fn call_result_roundtrip(
    bytes: &[u8],
) -> Result<Roundtrip, String> {
    let mut result: crate::read::QueryResult =
        wire_decode(bytes).map_err(|e| format!("decode failed: {e:?}"))?;
    result
        .resolve_value(crate::read::query_result::QueryResultValueKind::Call)
        .map_err(|e| format!("resolve failed: {e}"))?;
    written(&result)
}

/// QueryResult CALL refusal observer: some result-value refusals (e.g. the
/// reflective +2 tuple of design §10 carrying a payload other than exactly
/// one `[R, F]`) decode generically and are only rejected at the
/// request-directed CALL resolution, so the classifier checks both stages.
pub(in crate::wire::tests::wire_dictionary) fn observe_call_result_reject(
    bytes: &[u8],
) -> Option<Expected> {
    match wire_decode::<crate::read::QueryResult>(bytes) {
        Err(error) => classify(&error),
        Ok(mut result) => result
            .resolve_value(crate::read::query_result::QueryResultValueKind::Call)
            .err()
            .map(|_| Expected::Decode),
    }
}

/// Decode-then-re-encode one frame and require the exact original bytes.
pub(in crate::wire::tests::wire_dictionary) fn roundtrip<T>(
    bytes: &[u8],
) -> Result<Roundtrip, String>
where
    T: DeserializeOwned + serde::Serialize + std::fmt::Debug,
{
    let value: T = wire_decode(bytes).map_err(|e| format!("decode failed: {e:?}"))?;
    written(&value)
}

fn written<T: serde::Serialize + std::fmt::Debug>(value: &T) -> Result<Roundtrip, String> {
    let bytes = wire_encode(value).map_err(|e| format!("re-encode failed: {e}"))?;
    let debug = format!("{value:?}");
    Ok(Roundtrip { bytes, debug })
}

/// Observe the typed-error class of a failed decode, or `None` on success.
pub(in crate::wire::tests::wire_dictionary) fn observe_reject<T: DeserializeOwned>(
    bytes: &[u8],
) -> Option<Expected> {
    let error = wire_decode::<T>(bytes).err()?;
    classify(&error)
}

/// Observe the typed-error class of a failed decode through the full
/// `decode_subscription_data` entry — raw structural preflight first, then
/// `wire_decode::<SubscriptionData>`. This is the only way the depth-over-256
/// reject vector can exercise the §18 walk-before-typed-decode cap: a plain
/// `wire_decode::<SubscriptionData>` bypasses the raw walker and would run
/// the recursive `Value` decode before any depth bound applies. Any refusal
/// class other than `Decode` yields `None` so the driver fails loudly.
pub(in crate::wire::tests::wire_dictionary) fn observe_subscription_data_reject(
    bytes: &[u8],
) -> Option<Expected> {
    match decode_subscription_data(bytes) {
        Ok(_) => None,
        Err(SubscriptionWireError::Decode(_)) => Some(Expected::Decode),
        Err(_) => None,
    }
}

/// The concatenated accept dispatch: the core tables plus the
/// subscription segment; the "every type appears exactly once and every
/// entry is exercised" guarantees of the driver hold over the full set.
pub(in crate::wire::tests::wire_dictionary) fn accept_table(
    core: &'static [(&'static str, RoundtripFn)],
) -> Vec<(&'static str, RoundtripFn)> {
    core.iter()
        .copied()
        .chain(ACCEPT_TABLE.iter().copied())
        .collect()
}

/// The concatenated reject dispatch (see [`accept_table`]).
pub(in crate::wire::tests::wire_dictionary) fn reject_table(
    core: &'static [(&'static str, ObserveFn)],
) -> Vec<(&'static str, ObserveFn)> {
    core.iter()
        .copied()
        .chain(REJECT_TABLE.iter().copied())
        .collect()
}

/// Accept dispatch segment appended to `vector_tests.rs::TABLE`.
pub(in crate::wire::tests::wire_dictionary) const ACCEPT_TABLE: &[(&str, RoundtripFn)] = &[
    (
        "SubscriptionResultValue",
        roundtrip::<SubscriptionResultValue>,
    ),
    ("SubscribeGrant", roundtrip::<SubscribeGrant>),
    ("UnsubscribeGrant", roundtrip::<UnsubscribeGrant>),
    ("SubscriptionData", roundtrip::<SubscriptionData>),
    ("SubscriptionRecord", roundtrip::<SubscriptionRecord>),
    ("SubscriptionKeyRecord", roundtrip::<SubscriptionKeyRecord>),
    ("ReactiveError", roundtrip::<ReactiveError>),
    ("SubscriptionPush", roundtrip::<SubscriptionPush>),
];

/// Reject dispatch segment appended to `vector_tests.rs::REJECT_TABLE`.
/// The push root refuses unknown kinds, duplicate ids, trailing bytes,
/// per-kind field-role conflicts, an Event data array and nil optionals;
/// the data union refuses grant tags, a value member inside Keys, bad op
/// tags, DB-root-wrapped reactive bodies and raw nesting beyond the
/// `MAX_RAW_WIRE_DEPTH` preflight cap (the depth vector routes through
/// [`observe_subscription_data_reject`], the full `decode_subscription_data`
/// entry, instead of the bare `wire_decode` observer); the grant union
/// refuses record-only ids, reserved id 3, second entries, false markers,
/// sub + error together, missing/duplicate/signed ids and named substitutes.
pub(in crate::wire::tests::wire_dictionary) const REJECT_TABLE: &[(&str, ObserveFn)] = &[
    ("SubscriptionPush", observe_reject::<SubscriptionPush>),
    ("SubscriptionData", observe_subscription_data_reject),
    (
        "SubscriptionResultValue",
        observe_reject::<SubscriptionResultValue>,
    ),
    ("SubscribeGrant", observe_reject::<SubscribeGrant>),
];
