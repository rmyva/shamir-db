//! Receipt records for the node-local online-backup admin ops
//! (`StartBackupOp` / `BackupStatusOp` / `CancelBackupOp` in
//! `admin::types`).
//!
//! Plain declaration-order serde DTOs: the numeric wire members are the
//! declaration ordinals through the wire codec's `IndexedKeys` encoder, the
//! same rule the export receipts and the schema-receipt bodies follow.
//! Minimal shapes proposed by lane fkp14; the design pins the mechanism
//! (typed numeric view per op) but not the member list.

use serde::{Deserialize, Serialize};

/// Receipt for a successful `StartBackup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupStartReceipt {
    /// Node-local backup run id issued by the registry.
    pub backup_id: String,
    /// Destination root the run writes into (echo of the request).
    pub destination: String,
}

/// Receipt for `BackupStatus`: the running (or last finished) run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupStatusReceipt {
    /// Run id of the running or last run; absent before the first run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_id: Option<String>,
    /// Whether a backup is running right now.
    pub running: bool,
}

/// Receipt for `CancelBackup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupCancelReceipt {
    /// Whether a running backup was actually cancelled.
    pub cancelled: bool,
}
