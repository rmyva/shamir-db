//! Projections for the online-copy trio (`backup start|status|cancel`).

use serde_json::json;
use shamir_query_types::read::receipts::{
    BackupProgress, BackupReceiptDto, BackupRepoProgress, BackupSchedule, BackupScheduleLastRun,
    BackupScheduleRuns, CancelBackupReceipt, StartBackupReceipt, StatusBackupReceipt,
};
use shamir_types::types::value::QueryValue;

use crate::shell::output::{self, ShellError};

/// Alias of the one batch op every online-copy command sends.
pub(in crate::shell) const RESULT_ALIAS: &str = "result";

/// Fixed note: cancel is run-scoped, not id-scoped.
pub(in crate::shell) const CURRENT_RUN_NOTE: &str =
    "cancel targets the current run on this node; the operation carries no id";

/// Fixed note: the destination is echoed exactly as given.
pub(in crate::shell) const DESTINATION_NOTE: &str = "the destination is the server-side absolute path exactly as given; the shell did not resolve, create or check it";

/// Fixed note: a server failure's text is never reproduced.
pub(in crate::shell) const FAILURE_NOTE: &str =
    "the server reported a failure; its message text is never reproduced";

/// Project `backup start`: a map with exactly `backup_id` and `destination`.
pub(in crate::shell) fn project_start(v: &QueryValue) -> Result<serde_json::Value, ShellError> {
    let QueryValue::Map(fields) = v else {
        return Err(ShellError::Server);
    };
    if fields.len() != 2 {
        return Err(ShellError::Server);
    }
    let backup_id = text(fields.get("backup_id").ok_or(ShellError::Server)?)?;
    let destination = text(fields.get("destination").ok_or(ShellError::Server)?)?;
    Ok(json!({
        "backup_id": output::sanitize(backup_id),
        "destination": output::sanitize(destination),
        "destination_note": DESTINATION_NOTE,
    }))
}

/// Project `backup status` through a strict allowlist; integer counters
/// render as decimal strings and a failure is reported only as a boolean.
pub(in crate::shell) fn project_status(v: &QueryValue) -> Result<serde_json::Value, ShellError> {
    let QueryValue::Map(fields) = v else {
        return Err(ShellError::Server);
    };
    for key in fields.keys() {
        if !matches!(
            key.as_str(),
            "backup_id"
                | "destination"
                | "dest_dir"
                | "started_at_unix_ns"
                | "running"
                | "cancel_requested"
                | "stage"
                | "progress"
                | "excluded_repos"
                | "repos_in_snapshot"
                | "repos_created_during"
                | "last_error"
                | "schedule"
        ) {
            return Err(ShellError::Server);
        }
    }
    let backup_id = text(fields.get("backup_id").ok_or(ShellError::Server)?)?;
    let destination = text(fields.get("destination").ok_or(ShellError::Server)?)?;
    let dest_dir = optional_text(fields.get("dest_dir"))?;
    let started_at = digits(fields.get("started_at_unix_ns").ok_or(ShellError::Server)?)?;
    let running = boolean(fields.get("running").ok_or(ShellError::Server)?)?;
    let cancel_requested = boolean(fields.get("cancel_requested").ok_or(ShellError::Server)?)?;
    let stage = text(fields.get("stage").ok_or(ShellError::Server)?)?;
    let failed_by_last_error = if fields.get("last_error").is_some() {
        text(fields.get("last_error").ok_or(ShellError::Server)?)?;
        true
    } else {
        false
    };

    let QueryValue::Map(progress) = fields.get("progress").ok_or(ShellError::Server)? else {
        return Err(ShellError::Server);
    };
    for key in progress.keys() {
        if !matches!(
            key.as_str(),
            "stage" | "started_at_unix_ns" | "failed_stage" | "per_repo" | "last_error"
        ) {
            return Err(ShellError::Server);
        }
    }
    let progress_stage = text(progress.get("stage").ok_or(ShellError::Server)?)?;
    let progress_started = digits(
        progress
            .get("started_at_unix_ns")
            .ok_or(ShellError::Server)?,
    )?;
    let failed_stage = optional_text(progress.get("failed_stage"))?;
    if progress.get("last_error").is_some() {
        text(progress.get("last_error").ok_or(ShellError::Server)?)?;
    }
    let failed = failed_by_last_error || failed_stage.is_some();

    let QueryValue::List(entries) = progress.get("per_repo").ok_or(ShellError::Server)? else {
        return Err(ShellError::Server);
    };
    let mut repos = Vec::with_capacity(entries.len());
    for entry in entries {
        let QueryValue::Map(entry_fields) = entry else {
            return Err(ShellError::Server);
        };
        if entry_fields.len() != 3 {
            return Err(ShellError::Server);
        }
        for key in entry_fields.keys() {
            if !matches!(key.as_str(), "repo" | "bytes_hashed" | "files_hashed") {
                return Err(ShellError::Server);
            }
        }
        repos.push(json!({
            "repo": output::sanitize(
                text(entry_fields.get("repo").ok_or(ShellError::Server)?)?,
            ),
            "bytes_hashed": decimal(
                entry_fields.get("bytes_hashed").ok_or(ShellError::Server)?,
            )?,
            "files_hashed": decimal(
                entry_fields.get("files_hashed").ok_or(ShellError::Server)?,
            )?,
        }));
    }

    let QueryValue::List(excluded_items) =
        fields.get("excluded_repos").ok_or(ShellError::Server)?
    else {
        return Err(ShellError::Server);
    };
    let mut excluded_repos = Vec::with_capacity(excluded_items.len());
    for item in excluded_items {
        excluded_repos.push(output::sanitize(text(item)?));
    }

    let mut payload = json!({
        "backup_id": if backup_id.is_empty() {
            None
        } else {
            Some(output::sanitize(backup_id))
        },
        "destination": output::sanitize(destination),
        "dest_dir": dest_dir,
        "started_at_unix_ns": started_at,
        "running": running,
        "cancel_requested": cancel_requested,
        "stage": output::sanitize(stage),
        "failed": failed,
        "failed_stage": failed_stage,
        "excluded_repos": excluded_repos,
        "repos_in_snapshot": decimal(
            fields.get("repos_in_snapshot").ok_or(ShellError::Server)?,
        )?,
        "repos_created_during": decimal(
            fields.get("repos_created_during").ok_or(ShellError::Server)?,
        )?,
        "repos": repos,
        "progress_stage": output::sanitize(progress_stage),
        "progress_started_at_unix_ns": progress_started,
        "current_run_note": CURRENT_RUN_NOTE,
    });
    if failed {
        payload
            .as_object_mut()
            .ok_or(ShellError::Server)?
            .insert(String::from("failure_note"), json!(FAILURE_NOTE));
    }
    Ok(payload)
}

/// Project `backup cancel`: a map with exactly `cancelled`.
pub(in crate::shell) fn project_cancel(v: &QueryValue) -> Result<serde_json::Value, ShellError> {
    let QueryValue::Map(fields) = v else {
        return Err(ShellError::Server);
    };
    if fields.len() != 1 {
        return Err(ShellError::Server);
    }
    let cancelled = boolean(fields.get("cancelled").ok_or(ShellError::Server)?)?;
    Ok(json!({
        "cancelled": cancelled,
        "current_run_note": CURRENT_RUN_NOTE,
    }))
}

fn text(item: &QueryValue) -> Result<&str, ShellError> {
    match item {
        QueryValue::Str(value) => Ok(value),
        _ => Err(ShellError::Server),
    }
}

fn optional_text(item: Option<&QueryValue>) -> Result<Option<String>, ShellError> {
    match item {
        Some(item) => Ok(Some(output::sanitize(text(item)?))),
        None => Ok(None),
    }
}

fn decimal(item: &QueryValue) -> Result<String, ShellError> {
    match item {
        QueryValue::Int(number) if *number >= 0 => Ok(number.to_string()),
        _ => Err(ShellError::Server),
    }
}

fn digits(item: &QueryValue) -> Result<&str, ShellError> {
    let QueryValue::Str(value) = item else {
        return Err(ShellError::Server);
    };
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ShellError::Server);
    }
    Ok(value)
}

fn boolean(item: &QueryValue) -> Result<bool, ShellError> {
    match item {
        QueryValue::Bool(value) => Ok(*value),
        _ => Err(ShellError::Server),
    }
}

/// Convert the typed online-backup receipt into the named payload map the
/// strict `project_start` / `project_status` / `project_cancel` projections
/// read.
pub(in crate::shell) fn receipt_value(
    receipt: &BackupReceiptDto,
) -> Result<QueryValue, ShellError> {
    match receipt {
        BackupReceiptDto::Start(receipt) => Ok(start_value(receipt)),
        BackupReceiptDto::Status(receipt) => status_value(receipt),
        BackupReceiptDto::Cancel(receipt) => Ok(cancel_value(receipt)),
    }
}

fn u64_int(value: u64) -> Result<QueryValue, ShellError> {
    i64::try_from(value)
        .map(QueryValue::Int)
        .map_err(|_| ShellError::Server)
}

fn optional_field(
    target: &mut shamir_collections::TMap<String, QueryValue>,
    key: &str,
    value: &Option<Option<String>>,
) {
    if let Some(Some(text)) = value {
        target.insert(key.to_string(), QueryValue::Str(text.clone()));
    }
}

fn start_value(receipt: &StartBackupReceipt) -> QueryValue {
    let mut fields = shamir_collections::new_map();
    fields.insert(
        "backup_id".to_string(),
        QueryValue::Str(receipt.backup_id.clone()),
    );
    fields.insert(
        "destination".to_string(),
        QueryValue::Str(receipt.destination.clone()),
    );
    QueryValue::Map(fields)
}

fn cancel_value(receipt: &CancelBackupReceipt) -> QueryValue {
    let mut fields = shamir_collections::new_map();
    fields.insert("cancelled".to_string(), QueryValue::Bool(receipt.cancelled));
    QueryValue::Map(fields)
}

fn progress_value(progress: &BackupProgress) -> Result<QueryValue, ShellError> {
    let mut fields = shamir_collections::new_map();
    fields.insert("stage".to_string(), QueryValue::Str(progress.stage.clone()));
    optional_field(&mut fields, "failed_stage", &progress.failed_stage);
    fields.insert(
        "started_at_unix_ns".to_string(),
        QueryValue::Str(progress.started_at_unix_ns.clone()),
    );
    let mut repos = Vec::with_capacity(progress.per_repo.len());
    for entry in &progress.per_repo {
        repos.push(repo_progress_value(entry)?);
    }
    fields.insert("per_repo".to_string(), QueryValue::List(repos));
    optional_field(&mut fields, "last_error", &progress.last_error);
    Ok(QueryValue::Map(fields))
}

fn repo_progress_value(entry: &BackupRepoProgress) -> Result<QueryValue, ShellError> {
    let mut fields = shamir_collections::new_map();
    fields.insert("repo".to_string(), QueryValue::Str(entry.repo.clone()));
    fields.insert("bytes_hashed".to_string(), u64_int(entry.bytes_hashed)?);
    fields.insert("files_hashed".to_string(), u64_int(entry.files_hashed)?);
    Ok(QueryValue::Map(fields))
}

fn schedule_runs_value(runs: &BackupScheduleRuns) -> Result<QueryValue, ShellError> {
    let mut fields = shamir_collections::new_map();
    for (key, value) in [
        ("scheduled_started", runs.scheduled_started),
        ("scheduled_skipped_busy", runs.scheduled_skipped_busy),
        ("scheduled_skipped_window", runs.scheduled_skipped_window),
        ("scheduled_failed", runs.scheduled_failed),
        ("scheduled_completed", runs.scheduled_completed),
        ("failure_streak", runs.failure_streak),
        ("retention_deleted", runs.retention_deleted),
        ("retention_failed", runs.retention_failed),
    ] {
        fields.insert(key.to_string(), u64_int(value)?);
    }
    Ok(QueryValue::Map(fields))
}

fn schedule_last_run_value(run: &BackupScheduleLastRun) -> QueryValue {
    let mut fields = shamir_collections::new_map();
    fields.insert(
        "started_at_unix_ns".to_string(),
        QueryValue::Str(run.started_at_unix_ns.clone()),
    );
    fields.insert("result".to_string(), QueryValue::Str(run.result.clone()));
    fields.insert("stage".to_string(), QueryValue::Str(run.stage.clone()));
    if let Some(Some(reason)) = &run.reason {
        fields.insert("reason".to_string(), QueryValue::Str(reason.clone()));
    }
    QueryValue::Map(fields)
}

/// Convert one schedule section into the named map `jobs::project_schedule`
/// validates (also reachable through the status payload map).
fn schedule_value(schedule: &BackupSchedule) -> Result<QueryValue, ShellError> {
    let mut fields = shamir_collections::new_map();
    fields.insert("enabled".to_string(), QueryValue::Bool(schedule.enabled));
    fields.insert(
        "interval_seconds".to_string(),
        u64_int(schedule.interval_seconds)?,
    );
    if let Some(Some(window)) = &schedule.window {
        fields.insert("window".to_string(), QueryValue::Str(window.clone()));
    }
    fields.insert("keep_last".to_string(), u64_int(schedule.keep_last)?);
    fields.insert(
        "run_on_start".to_string(),
        QueryValue::Bool(schedule.run_on_start),
    );
    if let Some(Some(next)) = &schedule.next_run_unix_ns {
        fields.insert(
            "next_run_unix_ns".to_string(),
            QueryValue::Str(next.clone()),
        );
    }
    if let Some(Some(run)) = &schedule.last_run {
        fields.insert("last_run".to_string(), schedule_last_run_value(run));
    }
    fields.insert("runs".to_string(), schedule_runs_value(&schedule.runs)?);
    Ok(QueryValue::Map(fields))
}

fn status_value(receipt: &StatusBackupReceipt) -> Result<QueryValue, ShellError> {
    let mut fields = shamir_collections::new_map();
    fields.insert(
        "backup_id".to_string(),
        QueryValue::Str(receipt.backup_id.clone()),
    );
    fields.insert(
        "destination".to_string(),
        QueryValue::Str(receipt.destination.clone()),
    );
    optional_field(&mut fields, "dest_dir", &receipt.dest_dir);
    fields.insert(
        "started_at_unix_ns".to_string(),
        QueryValue::Str(receipt.started_at_unix_ns.clone()),
    );
    fields.insert("running".to_string(), QueryValue::Bool(receipt.running));
    fields.insert(
        "cancel_requested".to_string(),
        QueryValue::Bool(receipt.cancel_requested),
    );
    fields.insert("stage".to_string(), QueryValue::Str(receipt.stage.clone()));
    fields.insert("progress".to_string(), progress_value(&receipt.progress)?);
    fields.insert(
        "excluded_repos".to_string(),
        QueryValue::List(
            receipt
                .excluded_repos
                .iter()
                .map(|repo| QueryValue::Str(repo.clone()))
                .collect(),
        ),
    );
    fields.insert(
        "repos_in_snapshot".to_string(),
        u64_int(receipt.repos_in_snapshot)?,
    );
    fields.insert(
        "repos_created_during".to_string(),
        u64_int(receipt.repos_created_during)?,
    );
    optional_field(&mut fields, "last_error", &receipt.last_error);
    if let Some(Some(schedule)) = &receipt.schedule {
        fields.insert("schedule".to_string(), schedule_value(schedule)?);
    }
    Ok(QueryValue::Map(fields))
}
