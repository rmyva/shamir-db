//! State and narrow data view commands (design `admin-shell.md` §4.2, §4.4,
//! §9 PR3): `state status`, `version show`, `replication subscriptions`,
//! `data count`, `data head`, `data get`.
//!
//! Mapping evidence (all OBSERVED on this branch):
//! - `state status` / `version show` → the typed top-level
//!   `DbRequest::Status` (wire `db_message.rs`) through the SDK's
//!   `Client::status` (`client/api/admin/operations.rs`); the reply is
//!   `DbResponse::Status { status: OperatorStatus }`. The observed format
//!   epoch and stamp outcome were captured by the server LAUNCHER at boot;
//!   the shell never reads the data directory.
//! - `data count` → `Query::with_repo(..).select([count_all])`, limit only,
//!   no ORDER BY, through the batch path (`BatchOp::Read`); the engine
//!   labels the `COUNT(*)` cell `count` in the row map.
//! - `data head` → `Query::with_repo(..).limit(min(rows, 100))`, no ORDER BY
//!   (no ordering promise), through the batch path; shell-side caps:
//!   100 rows, 256 KiB of projected row bytes, and a 5 s MONOTONIC
//!   whole-operation budget.
//! - `data get` → the typed top-level `DbRequest::GetRecord` through the
//!   SDK's `Client::get_record`; NOT a batch op and NOT a cursor.
//!
//! Errors: server failures route through `crate::shell::connect::request_error`
//! (allowlisted stable codes only, never a verbatim server string). Every
//! authorized string is sanitized through `output::value` / `output::sanitize`;
//! peer-supplied text is never echoed raw.
//!
//! The strict `replication subscriptions` field projection lives in
//! [`super::projection`] (split off for the 1000-line file limit).

use std::time::Duration;

use serde_json::{json, Value};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::replication::replication_status;
use shamir_query_builder::select::count_all;
use shamir_query_builder::Query;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult};
use shamir_query_types::wire::db_message::{
    OperatorStatus, StatusRepository, StatusRole, StatusStampOutcome, StatusWal,
};
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, value, ShellError};

use super::projection::project_subscriptions;

/// `data head` hard row cap.
const HEAD_MAX_ROWS: u64 = 100;

/// `data head` projected-row byte budget.
const HEAD_MAX_ROW_BYTES: usize = 256 * 1024;

/// `data head` whole-operation monotonic budget.
const HEAD_WALL: Duration = Duration::from_secs(5);

/// A Base58 `RecordId` is at most 22 bytes; the shell caps before parsing.
const GET_KEY_MAX_BYTES: usize = 22;

/// (16 bytes). A malformed fence is a local usage error refused before any
/// connection.
fn parse_scope_hex(scope: &str) -> Result<[u8; 16], ShellError> {
    if scope.len() != 32 || !scope.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ShellError::Usage);
    }
    let mut out = [0u8; 16];
    for (i, chunk) in scope.as_bytes().chunks(2).enumerate() {
        let hi = (chunk[0] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (chunk[1] as char).to_digit(16).unwrap_or(0) as u8;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

/// Response alias for the single-entry batch (`data count`, `data head`,
/// `replication subscriptions`).
const RESULT_ALIAS: &str = "result";

/// Fixed merged-gap caveat (design §4.2): the shell NEVER uses the word
/// "lag"; the field is named and its non-authoritative nature stated.
const GAP_CAVEAT: &str = "gap_versions_merged is a merged, non-authoritative \
aggregate per repository; age is always unknown; this is not a measurement \
against a specific leader";

/// Fixed count caveat, shown ONLY when the statistics do not distinguish
/// the path (`index_used` absent): the ground truth is the engine dispatch
/// marker `index_used == Some("__record_counter__")` (O(1) counter);
/// any other `index_used` is a scan.
const COUNT_CAVEAT: &str = "the server statistics do not report whether the \
O(1) counter path or a scan produced this count";

/// Fixed no-ordering caveat for `data head` (design §4.4).
const HEAD_CAVEAT: &str = "rows are in server scan order; no ordering is \
promised and none may be assumed";

/// Fixed age caveat (design §6): the age field is always null; the shell
/// NEVER uses the word "lag" for it.
const AGE_CAVEAT: &str = "age is not sampled; zero can mean not sampled";

/// R5 step 3 state and narrow data view commands.
#[derive(Debug, Clone)]
pub(in crate::shell) enum StateCommand {
    /// `state status` — the P1 operator state snapshot.
    Status,
    /// `version show` — the P1 view: observed epoch and stamp outcome.
    VersionShow,
    /// `replication subscriptions` — the existing `ReplicationStatus` op.
    ReplicationSubscriptions,
    /// `data count DB REPO TABLE`.
    Count {
        db: String,
        repo: String,
        table: String,
    },
    /// `data head DB REPO TABLE N` — first N rows in server scan order.
    Head {
        db: String,
        repo: String,
        table: String,
        rows: u64,
    },
    /// `data get DB REPO TABLE KEY [SCOPE]` — the P2 exact-key point
    /// read; KEY is Base58 and SCOPE is the 32-hex-digit §B.6 dictionary
    /// fence (learned by the client when omitted), both validated before any
    /// connection.
    Get {
        db: String,
        repo: String,
        table: String,
        key: String,
        scope: Option<String>,
    },
}

impl StateCommand {
    /// Wire operation label (JSON v1 `op` field, §5). The stable command ID
    /// is supplied by the dispatcher (`parser::grammar::command_id`).
    pub(in crate::shell) fn op(&self) -> &'static str {
        match self {
            StateCommand::Status | StateCommand::VersionShow => "Status",
            StateCommand::ReplicationSubscriptions => "ReplicationStatus",
            StateCommand::Count { .. } | StateCommand::Head { .. } => "Read",
            StateCommand::Get { .. } => "GetRecord",
        }
    }

    /// Whether the command needs the profile's routing database floor
    /// (`data …` names its database explicitly; `status`/`version show`
    /// are server-wide; `replication subscriptions` runs through the batch
    /// path and carries the routing database floor, §4.2).
    pub(in crate::shell) fn requires_routing_db(&self) -> bool {
        matches!(self, StateCommand::ReplicationSubscriptions)
    }

    /// Pre-connection validation with the fixed typed refusal policy:
    /// a malformed Base58 `data get` KEY (or an over-long one) and a zero
    /// `data head` row count are local usage errors refused BEFORE any
    /// dial or request.
    pub(in crate::shell) fn validate(&self) -> Result<(), ShellError> {
        match self {
            StateCommand::Head { rows, .. } => {
                if *rows == 0 {
                    return Err(ShellError::Usage);
                }
                Ok(())
            }
            StateCommand::Get { key, scope, .. } => {
                if key.is_empty() || key.len() > GET_KEY_MAX_BYTES {
                    return Err(ShellError::InvalidRecordId);
                }
                // Base58 `RecordId` decode: a malformed key is the typed
                // `invalid_record_id` refusal (exit 1), never a panic and
                // never a scan.
                key.parse::<RecordId>()
                    .map(|_| ())
                    .map_err(|_| ShellError::InvalidRecordId)?;
                // The §B.6 scope fence: exactly 32 hex digits → 16 bytes.
                scope
                    .as_deref()
                    .map(parse_scope_hex)
                    .transpose()
                    .map(|_| ())
            }
            _ => Ok(()),
        }
    }

    /// Execute the command. `routing_db` is the profile database floor and
    /// is required only when [`requires_routing_db`](Self::requires_routing_db)
    /// is true. Authorization happens exclusively on the normal remote
    /// route; this code sends no privilege material.
    /// cancel-safe: NO — a sent request may still execute; do not retry on
    /// timeout.
    pub(in crate::shell) async fn execute(
        &self,
        client: &SessionClient,
        routing_db: Option<&str>,
    ) -> Result<Value, ShellError> {
        match self {
            StateCommand::Status => {
                let snapshot = client.status().await?;
                let payload = project_status(&snapshot);
                client.check_catalogue_output(&payload)?;
                Ok(payload)
            }
            StateCommand::VersionShow => {
                let snapshot = client.status().await?;
                let payload = project_version(&snapshot);
                client.check_catalogue_output(&payload)?;
                Ok(payload)
            }
            StateCommand::ReplicationSubscriptions => {
                let db = routing_db.ok_or(ShellError::Usage)?;
                let payload = self.run_batch(client, db, replication_status()).await?;
                client.check_catalogue_output(&payload)?;
                Ok(payload)
            }
            StateCommand::Count { db, repo, table } => {
                let query = Query::with_repo(repo.clone(), table.clone())
                    .select([count_all(0)])
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                let result = self.run_read(client, db, query).await?;
                let payload = project_count(&result)?;
                client.check_catalogue_output(&payload)?;
                Ok(payload)
            }
            StateCommand::Head {
                db,
                repo,
                table,
                rows,
            } => {
                let requested = *rows;
                // Shell-side cap: never request more than 100 rows.
                let limit = requested.min(HEAD_MAX_ROWS);
                let query = Query::with_repo(repo.clone(), table.clone())
                    .limit(limit)
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                // One monotonic deadline covers request + projection: the
                // read is bounded by `timeout_at` (elapsed maps to the typed
                // `head_wall_time`), and the SAME deadline bounds the local
                // CPU work in `project_head`.
                let deadline = tokio::time::Instant::now() + HEAD_WALL;
                let result = tokio::time::timeout_at(
                    deadline,
                    self.run_read_deinterned(client, db, repo, query),
                )
                .await
                .map_err(|_| ShellError::HeadWallTime)?;
                let result = result?;
                // The credential-reflection scan is part of the SAME
                // head deadline (projection + guard, one budget, no
                // retry — a sent request is never resent on expiry). The
                // deadline is consulted BEFORE the projection result is
                // unwrapped, and it is re-checked AFTER the credential
                // scan: an already-elapsed budget is the typed
                // `head_wall_time` refusal even when a projection error
                // is what the projection returned, and even when the
                // scan itself came back clean (exit 0) or refused
                // (exit 5).
                let projected = project_head(&result, requested, limit, deadline);
                Ok(head_tail(deadline, projected, |payload| {
                    client.check_catalogue_output(payload)
                })?)
            }
            StateCommand::Get {
                db,
                repo,
                table,
                key,
                scope,
            } => {
                // validate() already parsed this key; the parse is repeated
                // here because `key` is owned text and validate borrows.
                let id: RecordId = key.parse().map_err(|_| ShellError::InvalidRecordId)?;
                let record = match scope {
                    Some(scope) => {
                        let incarnation = parse_scope_hex(scope)?;
                        // Fetched before the read: names fetched after it
                        // could belong to another dictionary.
                        let dictionary = client.dump_repo(db, repo).await;
                        let record = client.get_record(db, repo, table, id, incarnation).await?;
                        dictionary?;
                        record
                    }
                    None => client
                        .sdk()
                        .get_record_named(db, repo, table, id)
                        .await
                        .map_err(request_error)?,
                };
                let payload = match record {
                    QueryRecord::Direct(qv) => value(&qv)?,
                    QueryRecord::Full(dval, _) => {
                        client.refresh_repo(db, repo).await?;
                        let qv = dval_to_named(client, db, repo, &dval)?;
                        value(&qv)?
                    }
                    _ => return Err(ShellError::Server),
                };
                client.check_catalogue_output(&payload)?;
                Ok(payload)
            }
        }
    }

    /// Send one single-op batch (`replication subscriptions`) on the routing
    /// database and project the single direct result record through the
    /// STRICT allowlisted subscription shape.
    async fn run_batch(
        &self,
        client: &SessionClient,
        db: &str,
        op: shamir_query_types::batch::BatchOp,
    ) -> Result<Value, ShellError> {
        let mut batch = Batch::new();
        let handle = batch.insert(RESULT_ALIAS, op);
        // Client-side validation failure is a local usage problem.
        let request = batch.try_build().map_err(|_| ShellError::Usage)?;
        let response = client.execute(db, request).await.map_err(request_error)?;
        let result = take_result(response, handle.slot())?;
        project_subscriptions(&result)
    }

    /// Send one single-query batch and return the UNPROJECTED
    /// [`QueryResult`] (records stay typed `QueryValue`s; projection is the
    /// caller's bounded job).
    async fn run_read(
        &self,
        client: &SessionClient,
        db: &str,
        query: shamir_query_types::read::ReadQuery,
    ) -> Result<QueryResult, ShellError> {
        let mut batch = Batch::new();
        let handle = batch.query(RESULT_ALIAS, query);
        let request = batch.try_build().map_err(|_| ShellError::Usage)?;
        let response = client.execute(db, request).await.map_err(request_error)?;
        take_result(response, handle.slot())
    }

    /// Send one single-query batch with the repo dictionary cached and the
    /// id-keyed rows de-interned into name-keyed `Direct` maps.
    async fn run_read_deinterned(
        &self,
        client: &SessionClient,
        db: &str,
        repo: &str,
        query: shamir_query_types::read::ReadQuery,
    ) -> Result<QueryResult, ShellError> {
        client.dump_repo(db, repo).await?;
        let mut batch = Batch::new();
        let handle = batch.query(RESULT_ALIAS, query);
        let request = batch.try_build().map_err(|_| ShellError::Usage)?;
        let response = client
            .execute_deinterned(db, request)
            .await
            .map_err(request_error)?;
        take_result(response, handle.slot())
    }
}

/// Extract the one-op batch result as an owned, unprojected
/// [`QueryResult`]. A missing or skipped op slot is a protocol mismatch,
/// reported as `Server` without echoing peer-supplied detail.
pub(super) fn take_result(response: BatchResponse, slot: u64) -> Result<QueryResult, ShellError> {
    let mut results = response.results;
    let result = results.get_mut(&OpSlot(slot)).ok_or(ShellError::Server)?;
    if result.skipped {
        return Err(ShellError::Server);
    }
    Ok(std::mem::take(result))
}

/// The single direct record of a one-alias batch, as a typed `QueryValue`.
pub(super) fn single_direct_value(result: &QueryResult) -> Result<QueryValue, ShellError> {
    let [record] = result.records.as_slice() else {
        return Err(ShellError::Server);
    };
    match record {
        QueryRecord::Direct(qv) => Ok(qv.clone()),
        _ => Err(ShellError::Server),
    }
}

/// Convert a row `DVal` into the named `QueryValue` shape using the cached
/// repo dictionary for map keys.
fn dval_to_named(
    client: &SessionClient,
    db: &str,
    repo: &str,
    dval: &DVal,
) -> Result<QueryValue, ShellError> {
    match dval {
        DVal::Null => Ok(QueryValue::Null),
        DVal::Bool(flag) => Ok(QueryValue::Bool(*flag)),
        DVal::Int(number) => Ok(QueryValue::Int(*number)),
        DVal::Uint(number) => i64::try_from(*number)
            .map(QueryValue::Int)
            .map_err(|_| ShellError::Server),
        DVal::Float(number) => Ok(QueryValue::F64(*number)),
        DVal::String(text) => Ok(QueryValue::Str(text.clone())),
        DVal::Binary(bytes) => Ok(QueryValue::Bin(bytes.clone())),
        DVal::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(dval_to_named(client, db, repo, item)?);
            }
            Ok(QueryValue::List(out))
        }
        DVal::Map(fields) => {
            let mut out = shamir_collections::new_map();
            for (key, value) in fields {
                let name = client
                    .field_name(db, repo, key.get())
                    .ok_or(ShellError::Server)?;
                out.insert(name, dval_to_named(client, db, repo, value)?);
            }
            Ok(QueryValue::Map(out))
        }
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => Err(ShellError::Server),
    }
}

/// Project the `data head` output under the byte budget: rows are held
/// UNPROJECTED in the [`QueryResult`] and projected one at a time; the
/// first row that would overflow the serialized-bytes cap stops the
/// projection and sets `bytes_truncated`. Byte accumulation uses checked
/// arithmetic and exact separators (one comma between rows, the
/// surrounding brackets). `rows_truncated` is marked ONLY when more rows
/// existed beyond the returned window AND the request exceeded the hard
/// row cap; `rows_capped` independently records pure request clamping.
/// The `more exist` signal is the typed pagination metadata of the actual
/// paged read route (`pagination.has_next`), never a
/// `records.len() == limit` inference. The rows are constrained to the
/// requested limit with `.take(limit)` so a dishonest peer's extra rows
/// are dropped, not projected. The shared monotonic deadline is checked
/// between rows and around them — INSIDE the loop, before and after the
/// last row (the tail CPU work); expiry is the typed `head_wall_time`
/// refusal (exit 7), never a partial success. A single row is NOT
/// interruptible: it is projected in full first, so one row's projection
/// cost is bounded only by the server's result cap — this is NOT a hard
/// wall-time bound on one row. An already-elapsed deadline wins over any
/// per-row projection refusal ([`head_error`]).
pub(in crate::shell) fn project_head(
    result: &QueryResult,
    requested: u64,
    limit: u64,
    deadline: tokio::time::Instant,
) -> Result<Value, ShellError> {
    let mut rows: Vec<Value> = Vec::new();
    // Exact serialization size: `[` + rows joined by `,` + `]`.
    let mut bytes = 2usize;
    let mut bytes_truncated = false;
    let max_rows = usize::try_from(limit).map_err(|_| ShellError::Server)?;
    for record in result.records.iter().take(max_rows) {
        if tokio::time::Instant::now() >= deadline {
            return Err(ShellError::HeadWallTime);
        }
        let rendered = match record {
            QueryRecord::Direct(qv) => value(qv),
            QueryRecord::Full(dval, _) => crate::shell::output::dval_value(dval),
            _ => Err(ShellError::Server),
        }
        .map_err(|error| head_error(deadline, error))?;
        let width = serde_json::to_string(&rendered)
            .map(|text| text.len())
            .map_err(|_| head_error(deadline, ShellError::ProjectionLimit))?;
        let separator: usize = if rows.is_empty() { 0 } else { 1 };
        let needed = separator
            .checked_add(width)
            .and_then(|needed| bytes.checked_add(needed))
            .ok_or_else(|| head_error(deadline, ShellError::ProjectionLimit))?;
        if needed > HEAD_MAX_ROW_BYTES {
            bytes_truncated = true;
            break;
        }
        bytes = needed;
        rows.push(rendered);
    }
    // The tail CPU work after the last row is also inside the budget.
    if tokio::time::Instant::now() >= deadline {
        return Err(ShellError::HeadWallTime);
    }
    // `more exist`: the typed pagination metadata of the paged read route —
    // never inferred from the returned row count (a full page does not
    // prove more rows, and extra peer rows are dropped by `.take` above).
    let more_exist = result.pagination.as_ref().is_some_and(|p| p.has_next);
    let rows_truncated = more_exist && requested > HEAD_MAX_ROWS;
    let mut out = json!({
        "rows": rows,
        "rows_requested": requested.to_string(),
        "rows_returned": rows.len().to_string(),
        "rows_truncated": rows_truncated,
        "bytes_truncated": bytes_truncated,
        "caveat": HEAD_CAVEAT,
    });
    if requested > HEAD_MAX_ROWS {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("rows_capped".into(), json!(true));
        }
    }
    Ok(out)
}

/// A projection refusal on the shared `data head` deadline keeps the
/// deadline's typed outcome: an already-elapsed budget wins over any
/// per-row projection error (exit 7 `head_wall_time`, never a misleading
/// exit 5). A single row is NOT interruptible — the budget is checked
/// between rows, so one row's projection cost is bounded only by the
/// server's result cap.
pub(in crate::shell) fn head_error(
    deadline: tokio::time::Instant,
    error: ShellError,
) -> ShellError {
    if tokio::time::Instant::now() >= deadline {
        ShellError::HeadWallTime
    } else {
        error
    }
}

/// The `data head` tail after the response arrived: project the rows under
/// the shared deadline, then run the SYNCHRONOUS credential-reflection scan
/// and consult the deadline ONE LAST TIME afterwards — an elapsed budget is
/// the typed `head_wall_time` refusal (exit 7) even when the scan came back
/// clean (which would otherwise exit 0) or refused (which would otherwise
/// exit 5). The scan itself is not interruptible: this is ordering, not
/// preemption.
pub(in crate::shell) fn head_tail(
    deadline: tokio::time::Instant,
    projected: Result<Value, ShellError>,
    scan: impl FnOnce(&Value) -> Result<(), ShellError>,
) -> Result<Value, ShellError> {
    head_tail_with_now(deadline, projected, scan, &tokio::time::Instant::now)
}

/// [`head_tail`] with its clock injected: every deadline consultation reads
/// `now()` instead of the ambient clock, so a test can drive the ordering
/// (before vs. after the scan) without sleeping. That covers BOTH
/// consultations: the projection refusal and the post-scan recheck.
pub(in crate::shell) fn head_tail_with_now<R>(
    deadline: tokio::time::Instant,
    payload: Result<R, ShellError>,
    scan: impl FnOnce(&R) -> Result<(), ShellError>,
    now: &dyn Fn() -> tokio::time::Instant,
) -> Result<R, ShellError> {
    // A projection refusal keeps the deadline's typed outcome when the budget
    // has elapsed by the time the tail runs (a runner descheduled between the
    // row error and here must still report exit 7, not exit 5). This reads the
    // injected clock, like the post-scan recheck below.
    let payload = match payload {
        Ok(value) => value,
        Err(error) => {
            if now() >= deadline {
                return Err(ShellError::HeadWallTime);
            }
            return Err(error);
        }
    };
    let scanned = scan(&payload);
    if now() >= deadline {
        return Err(ShellError::HeadWallTime);
    }
    scanned?;
    Ok(payload)
}

/// Project the `data count` result. The count row is exactly one direct
/// record: a map with EXACTLY the engine's `count` label carrying a
/// nonnegative integer, rendered as a decimal string. The engine dispatch
/// ground truth: `QueryStats` present with
/// `index_used == Some("__record_counter__")` is the O(1) counter path;
/// statistics present with `records_scanned > 0` is a scan (the plain
/// `CountAll` path); anything else stays `unknown` and carries the fixed
/// caveat — the shell never invents a scan marker.
pub(in crate::shell) fn project_count(result: &QueryResult) -> Result<Value, ShellError> {
    let count: i64 = match result.records.as_slice() {
        [QueryRecord::Projection(slots, _)] if slots.len() == 1 => match slots.values().next() {
            Some(DVal::Int(count)) if *count >= 0 => *count,
            _ => return Err(ShellError::Server),
        },
        [QueryRecord::Result(DVal::Int(count), _)] if *count >= 0 => *count,
        _ => {
            let qv = single_direct_value(result)?;
            let QueryValue::Map(fields) = &qv else {
                return Err(ShellError::Server);
            };
            if fields.len() != 1 {
                return Err(ShellError::Server);
            }
            let QueryValue::Int(count) = fields.get("count").ok_or(ShellError::Server)? else {
                return Err(ShellError::Server);
            };
            if *count < 0 {
                return Err(ShellError::Server);
            }
            *count
        }
    };
    let count_path = match &result.stats {
        Some(stats) if stats.index_used.as_deref() == Some("__record_counter__") => "counter",
        Some(stats) if stats.records_scanned > 0 => "scan",
        _ => "unknown",
    };
    let mut out = json!({
        "count": count.to_string(),
        "count_path": count_path,
    });
    if count_path == "unknown" {
        if let Some(obj) = out.as_object_mut() {
            obj.insert("caveat".into(), json!(COUNT_CAVEAT));
        }
    }
    Ok(out)
}

/// Project the P1 snapshot with sanitized strings; EVERY u64 counter,
/// epoch, uptime and age renders as a decimal string (design §5 payload
/// conventions — no large-number fidelity loss through JSON floats).
fn project_status(snapshot: &OperatorStatus) -> Value {
    json!({
        "server_version": output::sanitize(&snapshot.server_version),
        "format_epoch": snapshot.format_epoch.to_string(),
        "stamp_outcome": stamp_outcome(snapshot.stamp_outcome),
        "uptime_ms": snapshot.uptime_ms.to_string(),
        "role": role(snapshot.role),
        "node_id": snapshot.node_id.as_deref().map(output::sanitize),
        "gap_caveat": GAP_CAVEAT,
        "age_caveat": AGE_CAVEAT,
        "replication": snapshot
            .replication
            .iter()
            .map(|entry| {
                json!({
                    "db": output::sanitize(&entry.db),
                    "repo": output::sanitize(&entry.repo),
                    "gap_versions_merged": entry.gap_versions_merged.to_string(),
                    "age": Value::Null,
                    "receipt_age_ns": entry
                        .receipt_age_ns
                        .map(|age| age.to_string()),
                })
            })
            .collect::<Vec<Value>>(),
        "repositories": snapshot
            .repositories
            .iter()
            .map(project_repository)
            .collect::<Vec<Value>>(),
    })
}

/// `version show`: the boot-observed epoch and outcome, the binary
/// version they belong to, and the OBSERVED role/node id (the same
/// launcher-captured values `status` reports — the shell never reads the
/// data directory and never invents an identity).
fn project_version(snapshot: &OperatorStatus) -> Value {
    json!({
        "server_version": output::sanitize(&snapshot.server_version),
        "format_epoch": snapshot.format_epoch.to_string(),
        "stamp_outcome": stamp_outcome(snapshot.stamp_outcome),
        "role": role(snapshot.role),
        "node_id": snapshot.node_id.as_deref().map(output::sanitize),
    })
}

/// One repository: effective vs stored durability and the WAL telemetry,
/// with the semantics of `durability_export.rs`. Budget bytes render as the
/// documented large decimal strings; absent override leaves are `null`.
fn project_repository(repo: &StatusRepository) -> Value {
    json!({
        "db": output::sanitize(&repo.db),
        "repo": output::sanitize(&repo.repo),
        "effective": {
            "wal_commit": repo.effective.wal_commit.map(wal_commit),
            "wal_retention_max_bytes": repo
                .effective
                .wal_retention_max_bytes
                .map(|budget| budget.get().to_string()),
            "on_wal_retention_exceeded": repo
                .effective
                .on_wal_retention_exceeded
                .map(retention_overflow),
            "replication_serve": repo.effective.replication_serve.map(serve),
            "changelog_retention_max_age_secs": repo
                .effective
                .changelog_retention_max_age_secs
                .map(|limit| limit.get().to_string()),
            "changelog_retention_max_bytes": repo
                .effective
                .changelog_retention_max_bytes
                .map(|limit| limit.get().to_string()),
        },
        "stored": repo.stored.map(|stored| {
            json!({
                "wal_commit": stored.wal_commit.map(wal_commit),
                "wal_retention_max_bytes": stored
                    .wal_retention_max_bytes
                    .map(|budget| budget.get().to_string()),
                "on_wal_retention_exceeded": stored
                    .on_wal_retention_exceeded
                    .map(retention_overflow),
                "replication_serve": stored.replication_serve.map(serve),
                "changelog_retention_max_age_secs": stored
                    .changelog_retention_max_age_secs
                    .map(|limit| limit.get().to_string()),
                "changelog_retention_max_bytes": stored
                    .changelog_retention_max_bytes
                    .map(|limit| limit.get().to_string()),
            })
        }),
        "wal": project_wal(&repo.wal),
    })
}

/// WAL telemetry, rendered verbatim in field names; `pending_versions` is a
/// bound, not an exact count of unflushed records.
fn project_wal(wal: &StatusWal) -> Value {
    json!({
        "backend_mem": wal.backend_mem,
        "watermark_w": wal.watermark_w.to_string(),
        "recoverable_through": wal.recoverable_through.to_string(),
        "pending_versions": wal.pending_versions.to_string(),
        "first_pending_version": wal.first_pending_version.map(|v| v.to_string()),
        "first_pending_age_ns": wal.first_pending_age_ns.map(|age| age.to_string()),
        "sync_now_calls": wal.sync_now_calls.to_string(),
        "sync_rounds": wal.sync_rounds.to_string(),
        "sync_coalesced": wal.sync_coalesced.to_string(),
        "sync_errors": wal.sync_errors.to_string(),
        "sync_duration_ns": wal.sync_duration_ns.to_string(),
    })
}

/// Stable snake_case rendering of the boot stamp outcome (mirrored enum,
/// `db_message.rs`).
fn stamp_outcome(outcome: StatusStampOutcome) -> &'static str {
    match outcome {
        StatusStampOutcome::Created => "created",
        StatusStampOutcome::Adopted => "adopted",
        StatusStampOutcome::Unchanged => "unchanged",
        StatusStampOutcome::VersionUpdated => "version_updated",
        StatusStampOutcome::InspectedStampless => "inspected_stampless",
        StatusStampOutcome::InspectedOlder => "inspected_older",
    }
}

/// Stable snake_case rendering of the replication role.
fn role(role: StatusRole) -> &'static str {
    match role {
        StatusRole::Follower => "follower",
        StatusRole::Unknown => "unknown",
    }
}

fn wal_commit(tier: shamir_query_types::durability::WalCommitTier) -> &'static str {
    match tier {
        shamir_query_types::durability::WalCommitTier::Buffered => "buffered",
        shamir_query_types::durability::WalCommitTier::Synced => "synced",
    }
}

fn retention_overflow(action: shamir_query_types::durability::RetentionOverflow) -> &'static str {
    match action {
        shamir_query_types::durability::RetentionOverflow::RefuseWrites => "refuse_writes",
        shamir_query_types::durability::RetentionOverflow::DeclareGap => "declare_gap",
    }
}

fn serve(mode: shamir_query_types::durability::ReplicationServe) -> &'static str {
    match mode {
        shamir_query_types::durability::ReplicationServe::Durable => "durable",
        shamir_query_types::durability::ReplicationServe::CompletedReseed => "completed_reseed",
    }
}
