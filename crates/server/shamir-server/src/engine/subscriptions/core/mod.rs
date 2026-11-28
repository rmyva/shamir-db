//! Subscription core: the bridge orchestrator and event payload builders.
//! Re-exports only.

pub(crate) mod bridge;
pub mod payload;
#[cfg(test)]
pub(crate) mod test_hooks;
