//! Reply id 27: node-local online-backup receipts, keyed by an op-kind member.
//!
//! `{0: op_kind, 1: payload}` where op-kind 0 is `StartBackup`, 1 is
//! `BackupStatus` (the running or last finished run, including its nested
//! `progress` and optional `schedule` sections) and 2 is `CancelBackup`.
//! Optional members are double options: absent, explicit nil and present value
//! stay distinct on the wire.

use std::fmt;

use serde::de::{self, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::read::receipts::base::numeric_wire::numeric_serde_fields;
use crate::read::receipts::base::numeric_wire::StrictU8;

/// Reply id 27 payload.
#[derive(Debug, Clone, PartialEq)]
pub enum BackupReceiptDto {
    /// Op-kind 0: `StartBackup` acknowledgement.
    Start(StartBackupReceipt),
    /// Op-kind 1: `BackupStatus` snapshot.
    Status(Box<StatusBackupReceipt>),
    /// Op-kind 2: `CancelBackup` acknowledgement.
    Cancel(CancelBackupReceipt),
}

/// Op-kind 0 (`{0: backup_id, 1: destination}`).
#[derive(Debug, Clone, PartialEq)]
pub struct StartBackupReceipt {
    pub backup_id: String,
    pub destination: String,
}

/// Op-kind 1 (`{0..12: backup_id, destination, dest_dir, started_at_unix_ns,
/// running, cancel_requested, stage, progress, excluded_repos,
/// repos_in_snapshot, repos_created_during, last_error, schedule}`).
#[derive(Debug, Clone, PartialEq)]
pub struct StatusBackupReceipt {
    pub backup_id: String,
    pub destination: String,
    pub dest_dir: Option<Option<String>>,
    pub started_at_unix_ns: String,
    pub running: bool,
    pub cancel_requested: bool,
    pub stage: String,
    pub progress: BackupProgress,
    pub excluded_repos: Vec<String>,
    pub repos_in_snapshot: u64,
    pub repos_created_during: u64,
    pub last_error: Option<Option<String>>,
    pub schedule: Option<Option<BackupSchedule>>,
}

/// Op-kind 2 (`{0: cancelled}`).
#[derive(Debug, Clone, PartialEq)]
pub struct CancelBackupReceipt {
    pub cancelled: bool,
}

/// Per-run progress (`{0..4: stage, failed_stage, started_at_unix_ns,
/// per_repo, last_error}`).
#[derive(Debug, Clone, PartialEq)]
pub struct BackupProgress {
    pub stage: String,
    pub failed_stage: Option<Option<String>>,
    pub started_at_unix_ns: String,
    pub per_repo: Vec<BackupRepoProgress>,
    pub last_error: Option<Option<String>>,
}

/// One repository's hash counters (`{0..2: repo, bytes_hashed, files_hashed}`).
#[derive(Debug, Clone, PartialEq)]
pub struct BackupRepoProgress {
    pub repo: String,
    pub bytes_hashed: u64,
    pub files_hashed: u64,
}

/// Optional schedule section (`{0..7: enabled, interval_seconds, window,
/// keep_last, run_on_start, next_run_unix_ns, last_run, runs}`).
#[derive(Debug, Clone, PartialEq)]
pub struct BackupSchedule {
    pub enabled: bool,
    pub interval_seconds: u64,
    pub window: Option<Option<String>>,
    pub keep_last: u64,
    pub run_on_start: bool,
    pub next_run_unix_ns: Option<Option<String>>,
    pub last_run: Option<Option<BackupScheduleLastRun>>,
    pub runs: BackupScheduleRuns,
}

/// Last scheduled run (`{0..3: started_at_unix_ns, result, stage, reason}`).
#[derive(Debug, Clone, PartialEq)]
pub struct BackupScheduleLastRun {
    pub started_at_unix_ns: String,
    pub result: String,
    pub stage: String,
    pub reason: Option<Option<String>>,
}

/// Schedule counters (`{0..7: scheduled_started, scheduled_skipped_busy,
/// scheduled_skipped_window, scheduled_failed, scheduled_completed,
/// failure_streak, retention_deleted, retention_failed}`).
#[derive(Debug, Clone, PartialEq)]
pub struct BackupScheduleRuns {
    pub scheduled_started: u64,
    pub scheduled_skipped_busy: u64,
    pub scheduled_skipped_window: u64,
    pub scheduled_failed: u64,
    pub scheduled_completed: u64,
    pub failure_streak: u64,
    pub retention_deleted: u64,
    pub retention_failed: u64,
}

mod numeric {
    use serde::{Deserialize, Serialize};

    use super::{
        BackupProgress, BackupRepoProgress, BackupSchedule, BackupScheduleLastRun,
        BackupScheduleRuns,
    };

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorStartBackup {
        pub backup_id: String,
        pub destination: String,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorStatusBackup {
        pub backup_id: String,
        pub destination: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub dest_dir: Option<Option<String>>,
        pub started_at_unix_ns: String,
        pub running: bool,
        pub cancel_requested: bool,
        pub stage: String,
        pub progress: BackupProgress,
        pub excluded_repos: Vec<String>,
        pub repos_in_snapshot: u64,
        pub repos_created_during: u64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub last_error: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub schedule: Option<Option<BackupSchedule>>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorCancelBackup {
        pub cancelled: bool,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorBackupProgress {
        pub stage: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub failed_stage: Option<Option<String>>,
        pub started_at_unix_ns: String,
        pub per_repo: Vec<BackupRepoProgress>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub last_error: Option<Option<String>>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorBackupRepoProgress {
        pub repo: String,
        pub bytes_hashed: u64,
        pub files_hashed: u64,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorBackupSchedule {
        pub enabled: bool,
        pub interval_seconds: u64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub window: Option<Option<String>>,
        pub keep_last: u64,
        pub run_on_start: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub next_run_unix_ns: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub last_run: Option<Option<BackupScheduleLastRun>>,
        pub runs: BackupScheduleRuns,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorBackupScheduleLastRun {
        pub started_at_unix_ns: String,
        pub result: String,
        pub stage: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub reason: Option<Option<String>>,
    }

    #[derive(Serialize, Deserialize)]
    pub(super) struct MirrorBackupScheduleRuns {
        pub scheduled_started: u64,
        pub scheduled_skipped_busy: u64,
        pub scheduled_skipped_window: u64,
        pub scheduled_failed: u64,
        pub scheduled_completed: u64,
        pub failure_streak: u64,
        pub retention_deleted: u64,
        pub retention_failed: u64,
    }
}

numeric_serde_fields!(
    StartBackupReceipt,
    numeric,
    MirrorStartBackup,
    [backup_id, destination]
);
numeric_serde_fields!(
    StatusBackupReceipt,
    numeric,
    MirrorStatusBackup,
    [
        backup_id,
        destination,
        dest_dir,
        started_at_unix_ns,
        running,
        cancel_requested,
        stage,
        progress,
        excluded_repos,
        repos_in_snapshot,
        repos_created_during,
        last_error,
        schedule
    ]
);
numeric_serde_fields!(
    CancelBackupReceipt,
    numeric,
    MirrorCancelBackup,
    [cancelled]
);
numeric_serde_fields!(
    BackupProgress,
    numeric,
    MirrorBackupProgress,
    [
        stage,
        failed_stage,
        started_at_unix_ns,
        per_repo,
        last_error
    ]
);
numeric_serde_fields!(
    BackupRepoProgress,
    numeric,
    MirrorBackupRepoProgress,
    [repo, bytes_hashed, files_hashed]
);
numeric_serde_fields!(
    BackupSchedule,
    numeric,
    MirrorBackupSchedule,
    [
        enabled,
        interval_seconds,
        window,
        keep_last,
        run_on_start,
        next_run_unix_ns,
        last_run,
        runs
    ]
);
numeric_serde_fields!(
    BackupScheduleLastRun,
    numeric,
    MirrorBackupScheduleLastRun,
    [started_at_unix_ns, result, stage, reason]
);
numeric_serde_fields!(
    BackupScheduleRuns,
    numeric,
    MirrorBackupScheduleRuns,
    [
        scheduled_started,
        scheduled_skipped_busy,
        scheduled_skipped_window,
        scheduled_failed,
        scheduled_completed,
        failure_streak,
        retention_deleted,
        retention_failed
    ]
);

impl Serialize for BackupReceiptDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::Start(payload) => {
                map.serialize_entry(&0u8, &0u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
            Self::Status(payload) => {
                map.serialize_entry(&0u8, &1u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
            Self::Cancel(payload) => {
                map.serialize_entry(&0u8, &2u8)?;
                map.serialize_entry(&1u8, payload)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for BackupReceiptDto {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(BackupReceiptVisitor)
    }
}

struct BackupReceiptVisitor;

impl<'de> Visitor<'de> for BackupReceiptVisitor {
    type Value = BackupReceiptDto;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a backup receipt with numeric members 0 and 1")
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut op_kind: Option<u8> = None;
        let mut payload: Option<BackupReceiptPayload> = None;
        // Unconditional seen-set (#2618): a repeated member id is refused,
        // known or unknown; an UNKNOWN id's whole value is drained with
        // IgnoredAny and skipped (success replies only gain optional members).
        let mut seen: std::collections::BTreeSet<u8> = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<StrictU8>()? {
            match key.0 {
                0 if op_kind.is_none() => op_kind = Some(map.next_value::<StrictU8>()?.0),
                1 if payload.is_none() => {
                    let op_kind = op_kind.ok_or_else(|| {
                        de::Error::custom("backup receipt op-kind must precede payload")
                    })?;
                    payload = Some(match op_kind {
                        0 => BackupReceiptPayload::Start(map.next_value()?),
                        1 => BackupReceiptPayload::Status(map.next_value()?),
                        2 => BackupReceiptPayload::Cancel(map.next_value()?),
                        _ => return Err(de::Error::custom("unknown backup receipt op-kind")),
                    });
                }
                other if other != 0 && other != 1 && seen.insert(other) => {
                    // Member ids are only 0 and 1; the op-kind VALUES 0, 1
                    // and 2 live inside member 0. The compatibility contract
                    // skips an unknown member's value while still refusing a
                    // repeated id.
                    let _: serde::de::IgnoredAny = map.next_value()?;
                }
                _ => {
                    return Err(de::Error::custom(
                        "invalid or duplicate backup receipt member",
                    ));
                }
            }
        }
        match (op_kind, payload) {
            (Some(0), Some(BackupReceiptPayload::Start(value))) => {
                Ok(BackupReceiptDto::Start(value))
            }
            (Some(1), Some(BackupReceiptPayload::Status(value))) => {
                Ok(BackupReceiptDto::Status(value))
            }
            (Some(2), Some(BackupReceiptPayload::Cancel(value))) => {
                Ok(BackupReceiptDto::Cancel(value))
            }
            _ => Err(de::Error::custom("incomplete backup receipt")),
        }
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom("backup receipt must be a map"))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(de::Error::custom("backup receipt must be a map"))
    }
}

enum BackupReceiptPayload {
    Start(StartBackupReceipt),
    Status(Box<StatusBackupReceipt>),
    Cancel(CancelBackupReceipt),
}
