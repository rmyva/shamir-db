//! Directories of names and backups.

use shamir_query_types::read::receipts::{
    BackupProgress, BackupReceiptDto, BackupRepoProgress, BackupSchedule, BackupScheduleLastRun,
    BackupScheduleRuns, ListDirectoryReceipt, StatusBackupReceipt, UserDirectoryEntry,
};
use shamir_query_types::read::TypedReplyDto;

use super::receipts::{shared, some, text, written, Typed};

pub(super) fn directories() -> Vec<Typed> {
    vec![
        shared(
            "typed-reply-list-directory-accept",
            r#"{"list": "users"}"#,
            r#"{
                "users": [{"name": "alice", "principal64": 7, "superuser": true}]
            }"#,
        ),
        written(
            "a user of one database",
            r#"{"list": "users"}"#,
            TypedReplyDto::ListDirectory(ListDirectoryReceipt::Users(vec![UserDirectoryEntry {
                name: text("ann"),
                principal64: 1 << 63,
                superuser: false,
                database: some("app"),
            }])),
            r#"{
                "users": [
                    {
                        "name": "ann",
                        "principal64": {"$u64": "9223372036854775808"},
                        "superuser": false,
                        "database": "app"
                    }
                ]
            }"#,
        ),
        shared(
            "typed-reply-list-directory-functions",
            r#"{"list": "functions"}"#,
            r#"{
                "functions": [{"name": "fn", "kind": "wasm"}]
            }"#,
        ),
        shared(
            "typed-reply-list-directory-validators",
            r#"{"list": "validators"}"#,
            r#"{
                "validators": [
                    {"id": "id1", "name": "v", "kind": "wasm", "bound_in": ["main/t"]}
                ]
            }"#,
        ),
        shared(
            "typed-reply-list-directory-function-folders",
            r#"{"list": "function_folders"}"#,
            r#"{
                "function_folders": ["scripts", "scripts/daily"]
            }"#,
        ),
    ]
}

pub(super) fn backups() -> Vec<Typed> {
    let status = r#"{"backup_status": true}"#;
    vec![
        shared(
            "typed-reply-backup-start-accept",
            r#"{"start_backup": true, "to": "/backups"}"#,
            r#"{
                "op_kind": "start",
                "payload": {"backup_id": "ob-1", "destination": "/backups"}
            }"#,
        ),
        shared(
            "typed-reply-backup-status-accept",
            status,
            r#"{
                "op_kind": "status",
                "payload": {
                    "backup_id": "ob-1",
                    "destination": "/backups",
                    "dest_dir": "/backups/d",
                    "started_at_unix_ns": "123",
                    "running": true,
                    "cancel_requested": false,
                    "stage": "Hash",
                    "progress": {
                        "stage": "Hash",
                        "started_at_unix_ns": "123",
                        "per_repo": [{"repo": "main", "bytes_hashed": 10, "files_hashed": 2}]
                    },
                    "excluded_repos": ["tmp"],
                    "repos_in_snapshot": 3,
                    "repos_created_during": 1,
                    "last_error": null
                }
            }"#,
        ),
        shared(
            "typed-reply-backup-status-absent",
            status,
            r#"{
                "op_kind": "status",
                "payload": {
                    "backup_id": "ob-1",
                    "destination": "/backups",
                    "started_at_unix_ns": "123",
                    "running": false,
                    "cancel_requested": false,
                    "stage": "Idle",
                    "progress": {"stage": "Idle", "started_at_unix_ns": "0", "per_repo": []},
                    "excluded_repos": [],
                    "repos_in_snapshot": 0,
                    "repos_created_during": 0
                }
            }"#,
        ),
        shared(
            "typed-reply-backup-status-explicit-nil",
            status,
            r#"{
                "op_kind": "status",
                "payload": {
                    "backup_id": "ob-1",
                    "destination": "/backups",
                    "dest_dir": null,
                    "started_at_unix_ns": "123",
                    "running": true,
                    "cancel_requested": false,
                    "stage": "Idle",
                    "progress": {"stage": "Idle", "started_at_unix_ns": "0", "per_repo": []},
                    "excluded_repos": [],
                    "repos_in_snapshot": 0,
                    "repos_created_during": 0,
                    "last_error": null,
                    "schedule": null
                }
            }"#,
        ),
        written(
            "a scheduled backup",
            status,
            scheduled_backup(),
            r#"{
                "op_kind": "status",
                "payload": {
                    "backup_id": "ob-2",
                    "destination": "/b",
                    "dest_dir": "/b/d",
                    "started_at_unix_ns": "1",
                    "running": false,
                    "cancel_requested": true,
                    "stage": "Failed",
                    "progress": {
                        "stage": "Failed",
                        "failed_stage": "Hash",
                        "started_at_unix_ns": "1",
                        "per_repo": [{"repo": "main", "bytes_hashed": 1, "files_hashed": 2}],
                        "last_error": "disk"
                    },
                    "excluded_repos": [],
                    "repos_in_snapshot": 1,
                    "repos_created_during": 0,
                    "last_error": "disk",
                    "schedule": {
                        "enabled": true,
                        "interval_seconds": 3600,
                        "window": "01:00-02:00",
                        "keep_last": 7,
                        "run_on_start": false,
                        "next_run_unix_ns": "2",
                        "last_run": {
                            "started_at_unix_ns": "1",
                            "result": "failed",
                            "stage": "Hash",
                            "reason": "disk"
                        },
                        "runs": {
                            "scheduled_started": 1,
                            "scheduled_skipped_busy": 2,
                            "scheduled_skipped_window": 3,
                            "scheduled_failed": 4,
                            "scheduled_completed": 5,
                            "failure_streak": 6,
                            "retention_deleted": 7,
                            "retention_failed": 8
                        }
                    }
                }
            }"#,
        ),
        shared(
            "typed-reply-backup-cancel-accept",
            r#"{"cancel_backup": true}"#,
            r#"{
                "op_kind": "cancel",
                "payload": {"cancelled": true}
            }"#,
        ),
    ]
}

fn scheduled_backup() -> TypedReplyDto {
    TypedReplyDto::BackupReceipt(BackupReceiptDto::Status(Box::new(StatusBackupReceipt {
        backup_id: text("ob-2"),
        destination: text("/b"),
        dest_dir: some("/b/d"),
        started_at_unix_ns: text("1"),
        running: false,
        cancel_requested: true,
        stage: text("Failed"),
        progress: BackupProgress {
            stage: text("Failed"),
            failed_stage: some("Hash"),
            started_at_unix_ns: text("1"),
            per_repo: vec![BackupRepoProgress {
                repo: text("main"),
                bytes_hashed: 1,
                files_hashed: 2,
            }],
            last_error: some("disk"),
        },
        excluded_repos: Vec::new(),
        repos_in_snapshot: 1,
        repos_created_during: 0,
        last_error: some("disk"),
        schedule: Some(Some(BackupSchedule {
            enabled: true,
            interval_seconds: 3600,
            window: some("01:00-02:00"),
            keep_last: 7,
            run_on_start: false,
            next_run_unix_ns: some("2"),
            last_run: Some(Some(BackupScheduleLastRun {
                started_at_unix_ns: text("1"),
                result: text("failed"),
                stage: text("Hash"),
                reason: some("disk"),
            })),
            runs: BackupScheduleRuns {
                scheduled_started: 1,
                scheduled_skipped_busy: 2,
                scheduled_skipped_window: 3,
                scheduled_failed: 4,
                scheduled_completed: 5,
                failure_streak: 6,
                retention_deleted: 7,
                retention_failed: 8,
            },
        })),
    })))
}
