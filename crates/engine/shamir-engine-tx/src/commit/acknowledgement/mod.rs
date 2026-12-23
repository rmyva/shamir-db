mod tail;

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub use tail::apply_backpressure;
#[allow(unused_imports)] // Preserve the original crate-internal commit paths.
pub(crate) use tail::apply_backpressure_with_budget;
pub use tail::{
    acknowledge_known_outcome, commit_tx_with_cancel, commit_tx_with_kind, commit_tx_with_options,
};
