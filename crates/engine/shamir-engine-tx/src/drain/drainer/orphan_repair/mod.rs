mod metrics;
mod missing_evidence;
pub mod repair;
mod rescan;
mod settle;

pub(in crate::tx::drain::drainer) use metrics::{record_orphan_failure, Metrics};
#[doc(hidden)]
pub use missing_evidence::settle_missing_evidence;
pub(in crate::tx::drain::drainer) use rescan::rescan_window_prefix;

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub use repair::repair_event;
pub(in crate::tx::drain::drainer) use settle::{
    invalidate_counts, prepare_vectors, settle_event, Promotion,
};
