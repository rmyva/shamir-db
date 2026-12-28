use serde::{Deserialize, Serialize};

use super::row::SeedStatusRow;

/// Live replication-status reply envelope: the typed form of the real
/// `{subscriptions: [row...]}` admin record (report #2072, wire contract
/// item: reply-record ID 8 payload `{0: [row...]}` in numeric mode).
///
/// The envelope requires the `subscriptions` key (an empty list is the
/// legitimate empty status) and the numeric projection carries exactly one
/// member at declaration index 0; an unknown member is skipped (success
/// replies gain optional members within one query-version major; a
/// duplicate member id is refused).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SeedSubscriptionLiveStatus {
    pub subscriptions: Vec<SeedStatusRow>,
}
