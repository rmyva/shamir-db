//! Offline commands and the data directory: its lock, the rights a command
//! started as root or Administrator works with, and the audit of its actions.

mod access;
mod audit_record;
#[cfg(unix)]
mod data_owner;
pub(crate) mod maintenance_lock;
#[cfg(windows)]
mod reparse;

#[cfg(test)]
mod tests;

pub(crate) use access::{enter, DataUse};
pub use access::{enter_for_command, AccessError, OfflineAccess};
pub(crate) use audit_record::OfflineAudit;
pub use audit_record::{journal_holds, AuditRecordError};
