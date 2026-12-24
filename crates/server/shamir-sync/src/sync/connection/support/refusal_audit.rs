//! How often a refusal before the login is written to the audit log.

use std::sync::Arc;

use scc::HashCache;
use shamir_collections::THasher;
use shamir_connect::common::time::ns;
use shamir_connect::server::lockout::Subnet;

/// One record per subnet and minute; the counter `auth_attempts_total` has
/// every refusal.
const REFUSAL_AUDIT_INTERVAL_NS: u64 = ns::MINUTE;

/// Subnets remembered at once. A forgotten one is written again.
const REFUSAL_AUDIT_SUBNETS: usize = 4096;

/// Remembers when a refusal of each subnet was last written. An unauthenticated
/// peer decides how often it is refused, so it must not decide how fast the
/// durable log grows.
#[derive(Clone)]
pub struct RefusalAudit(Arc<HashCache<Subnet, u64, THasher>>);

impl Default for RefusalAudit {
    fn default() -> Self {
        Self(Arc::new(HashCache::with_capacity_and_hasher(
            0,
            REFUSAL_AUDIT_SUBNETS,
            THasher::default(),
        )))
    }
}

impl RefusalAudit {
    /// Whether the refusal of `subnet` at `now_ns` is to be written.
    pub(crate) fn is_due(&self, subnet: Subnet, now_ns: u64) -> bool {
        if let Some(mut written_at) = self.0.get_sync(&subnet) {
            let due = now_ns.saturating_sub(*written_at.get()) >= REFUSAL_AUDIT_INTERVAL_NS;
            if due {
                *written_at.get_mut() = now_ns;
            }
            return due;
        }
        self.0.put_sync(subnet, now_ns).is_ok()
    }
}
