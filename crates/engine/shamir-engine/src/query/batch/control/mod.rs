//! Cross-cutting batch controls: the authorization gate, the op watchdog,
//! the request scope preflight and write-receipt commit visibility propagation.

pub(super) mod authorized;
pub(super) mod implicit;
pub(super) mod op_watchdog;
pub(crate) mod receipts;
pub(super) mod scope_fence;
