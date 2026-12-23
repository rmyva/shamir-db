use serde::{Deserialize, Serialize};

use super::row::SeedStatusRow;

/// Live replication-status reply envelope: the typed form of the real
/// `{subscriptions: [row...]}` admin record (report #2072, wire contract
/// item: reply-record ID 8 payload `{0: [row...]}` in numeric mode).
///
/// The envelope is strict: the `subscriptions` key is required (an empty
/// list is the legitimate empty status), any other key is refused, and the
/// numeric projection carries exactly one member at declaration index 0.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedSubscriptionLiveStatus {
    pub subscriptions: Vec<SeedStatusRow>,
}
