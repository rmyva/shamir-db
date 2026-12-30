//! Static runtime policy: protocol versions and transaction commit policy.

pub mod offline_access;
pub(crate) use offline_access::maintenance_lock;

mod offline_commands;
pub use offline_commands::{jack_public_key, quarantine_release, server_key};
pub mod service;
pub mod superuser_recovery;
pub(crate) mod transactions_config;
pub use shamir_sync::version;
#[cfg(windows)]
pub mod windows_service;
