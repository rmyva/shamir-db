//! Replication seed subscription wire types.
//!
//! `status.rs` is the legacy named-only `SeedRepositoryStatus` DTO (kept
//! for compatibility, unreachable from the live wire roots). The live
//! reply-record ID 8 family is the `live_status` / `repository_row` /
//! `catalogue_row` / `row` quartet below.

mod status;

mod catalogue_row;
mod live_status;
mod repository_row;
mod row;

pub use catalogue_row::SeedCatalogueLiveStatus;
pub use live_status::SeedSubscriptionLiveStatus;
pub use repository_row::{SeedInstallationState, SeedLineageIdentity, SeedRepositoryLiveStatus};
pub use row::SeedStatusRow;
pub use status::SeedRepositoryStatus;
