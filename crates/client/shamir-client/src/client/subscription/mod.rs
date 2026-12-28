//! Push-frame demultiplexing for live subscriptions.

mod grant_reader;
mod handle;
mod keepalive;
mod registry;
mod slot_scan;
#[cfg(test)]
mod tests;

pub use grant_reader::CheckedSlot;
pub(crate) use grant_reader::{
    batch_results_span, check_reply_slots, expected_slots, ExpectedSlot,
};
pub(crate) use handle::SubEnd;
pub(crate) use handle::CLIENT_SUB_CHANNEL_CAP;
pub use handle::{PushReceiver, PushSender, SubscriptionHandle};
pub use keepalive::DEFAULT_KEEPALIVE;
pub(crate) use keepalive::{keepalive_task, note_send, PingLink};
#[cfg(test)]
pub(crate) use registry::{
    logs_drop, CLOSED_MARKS_CAP, EARLY_BUFFER_BYTES_CAP, EARLY_BUFFER_CAP, EARLY_BUFFER_TOTAL_CAP,
};
pub(crate) use registry::{SubsMap, SubscriptionRegistry};
// Additive typed inner decoder: the lane-1 `SubscriptionData` root over a
// push's raw `data` bin. Existing `Vec<u8>` callers keep working; this
// only widens what a consumer CAN decode, never what it must.
pub use shamir_query_types::subscription_wire::{
    decode_subscription_data, CheckedGrant, SubscriptionData, SubscriptionDataOp,
    SubscriptionWireError,
};
pub(crate) use slot_scan::{
    classify_root, map_member, skip_value, MemberKey, RootClass, SlotScanError,
};
