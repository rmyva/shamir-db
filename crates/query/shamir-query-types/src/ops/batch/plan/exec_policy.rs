//! Server-owned execution policy, separate from request limits.

use crate::batch::BatchLimits;

/// Server-owned policy passed separately from the request DTO.
/// Clients cannot influence this policy through their request limits.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecPolicy {
    pub caps: BatchLimits,
    /// Allocated-version read budget; embedded callers may explicitly override it.
    pub read_visibility_timeout_ms: u64,
    pub enforce_result_size: bool,
    /// Most bytes of an encoded reply that the connection can send; `None` where
    /// it has no such bound. The results of a transactional batch are held
    /// against it before the commit. It does not bound the work, as `caps` do.
    pub max_reply_bytes: Option<usize>,
}

impl ExecPolicy {
    /// Embedded execution uses hard engine caps without result-size enforcement.
    pub const EMBEDDED: ExecPolicy = ExecPolicy {
        caps: BatchLimits::CEILING,
        read_visibility_timeout_ms: 5000,
        enforce_result_size: false,
        max_reply_bytes: None,
    };
}
