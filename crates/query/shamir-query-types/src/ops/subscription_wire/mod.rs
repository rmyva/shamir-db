//! Shared Rust wire contract of the numeric subscription path (lane 1,
//! #2028): the slot-qualified grant result value, the inner data union
//! inside a push `data` bin, the outer push root, and the
//! request-directed grant slot reader.
//!
//! # Roots and allocations (report 451 §2)
//!
//! * `SubscriptionResultValue` — value-slot union at
//!   `results[alias].value`: one-entry unsigned map
//!   `{9: SubscribeGrant}` / `{10: UnsubscribeGrant}`. Record-only ids
//!   0–2 export, 3 forbidden, 4 changes-since, 5–7 migration,
//!   8 replication status stay in `ReplyTypeId`; 9/10 are refused in
//!   `records` and 0–8 are refused in a grant slot. No new
//!   `QueryRecord::TypedReply` case; the public `QueryResult.value`
//!   type is unchanged.
//! * `SubscriptionData` — the independent root inside the Event
//!   `data` bin: `{0: Records, 1: Keys, 2: ReactiveSuccess(bare
//!   BatchResponse), 3: ReactiveError{0: error}}`.
//! * `SubscriptionPush` — outer struct root:
//!   `{0 kind, 1 sub, 2 seq, 3 data?:bin, 4 gap_at?}`,
//!   `PushKind` Event 0 / Gap 1 / SlowConsumer 2 / Ready 3 / Closed 4.
//!
//! # Registrar checklist (lane 6 — mechanical additions only)
//!
//! * Roots to add: `SubscriptionPush` (independent struct root),
//!   `SubscriptionData` (independent union root),
//!   `SubscriptionResultValue` (value-slot union root).
//! * Member ids to pin: grant tags 9/10; grant fields
//!   `{0 subscription_grant, 1 sources_count, 2 sub?, 3 error?}` and
//!   `{0 unsubscribe_grant, 1 sub_id}`; data union tags 0–3;
//!   Records `{0 table, 1 op(0/1), 2 key, 3 value?, 4 commit_version}`;
//!   Keys `{0, 1, 2, 3}` (no value); ReactiveError `{0 error}`;
//!   push `{0 kind, 1 sub, 2 seq, 3 data?, 4 gap_at?}`.
//! * Hooks to declare: strict unsigned map keys (wider uint markers
//!   accepted); optional-member presence (`sub`/`error`/`value`/
//!   `data`/`gap_at` absent, never nil); BIN adapter on
//!   `SubscriptionPush.data` only; explicit union-tag projections for
//!   the three unions; `SubscriptionDataOp` reusing the numeric
//!   discriminants of `ChangeOpKind`.
//! * Edges to register (at expected paths only): `BIN →
//!   SubscriptionData` at `SubscriptionPush.data`;
//!   `QueryResult.value → SubscriptionResultValue` only for executed
//!   subscribe/unsubscribe aliases; `SubscriptionRecord.key` /
//!   `.value` and `SubscriptionKeyRecord.key` as literal
//!   `QueryValue` edges (no operand-walk inside record data). A
//!   `Vec<u8>` or `QueryValue` is NOT a source graph edge into a
//!   union interior.
//!
//! Types here are strict codecs and DTOs only — no live writer, no
//! network emission. Grant handling is numeric-only: there is no named
//! grant projection (the former `to_named_value` methods were removed
//! from `grant.rs`), so named-format grant bytes are never produced or
//! compared here.

pub mod context;
pub mod data;
pub mod envelope;
pub mod error;
pub mod grant;

pub use context::{check_grant, CheckedGrant, ExpectedGrant, GrantSlot};
pub use data::{
    decode_subscription_data, encode_subscription_data, ReactiveError, SubscriptionData,
    SubscriptionDataOp, SubscriptionKeyRecord, SubscriptionRecord, KEYS_TAG, REACTIVE_ERROR_TAG,
    REACTIVE_SUCCESS_TAG, RECORDS_TAG,
};
pub use envelope::{decode_push, encode_push, PushKind, SubscriptionPush};
pub use error::SubscriptionWireError;
pub use grant::{
    decode_grant, encode_grant, SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
    SUBSCRIBE_GRANT_TAG, UNSUBSCRIBE_GRANT_TAG,
};

#[cfg(test)]
mod tests;
