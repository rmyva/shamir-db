//! The connection limits all listeners share.

use std::net::IpAddr;

use shamir_transport_jack::JackConnectionGate;

use crate::conn_limiter::{ConnLimiter, PerIpLimiter};

/// Takes a place of the server and one of the address, held while the
/// connection is open. The transport has limits of its own beside these.
pub(super) struct SharedConnectionLimits {
    pub(super) global: ConnLimiter,
    pub(super) per_ip: PerIpLimiter,
}

impl JackConnectionGate for SharedConnectionLimits {
    fn admit(&self, peer: IpAddr) -> Option<Box<dyn Send + 'static>> {
        let global = self.global.try_acquire_unauthenticated()?;
        let per_ip = self.per_ip.try_acquire(peer)?;
        Some(Box::new((global, per_ip)))
    }
}
