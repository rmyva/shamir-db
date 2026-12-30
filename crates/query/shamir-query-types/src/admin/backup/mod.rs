//! Typed numeric backup receipts (design `field-id-wire.md`, registry
//! actions section: every service family needs a typed numeric view by op;
//! no `Direct` maps on the wire).

pub mod observe;
pub mod receipts;

pub use receipts::{BackupCancelReceipt, BackupStartReceipt, BackupStatusReceipt};

#[cfg(test)]
mod tests;
