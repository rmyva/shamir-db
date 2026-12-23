/**
 * Operator surface: cancellation, shape statistics, operator status, online
 * backup and logical export. Mirrors `admin/activity`, `admin/shape_stats`,
 * `admin/types/ddl/migration_ops.rs` and `wire/.../operator_status.rs`.
 *
 * Unsigned 64-bit counters decode as `number` or, above 2^53, `bigint`.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { DurabilityOverride } from '../schema/ddl.js';

type U64 = number | bigint;

// ── cancellation ────────────────────────────────────────────────────

export interface CancelRequestOp {
  cancel_request: U64;
}
export interface CancelTxOp {
  cancel_tx: U64;
}
export interface CancelCursorAdminOp {
  cancel_cursor_admin: U64;
}
/** Result of a cancellation attempt, not the cancelled work's own reply. */
export type CancelOutcome = 'cancelled' | 'already_finished' | 'already_committing' | 'not_cancellable';

// ── shape statistics ────────────────────────────────────────────────

export interface ShapeStatsRequest {
  repo: string;
  /** Page size; the server defaults to 50 and caps at 256. */
  limit?: number;
}
export interface ListShapeStatsOp extends ShapeStatsRequest {
  list_shape_stats: true;
}
export interface ResetShapeStatsOp {
  reset_shape_stats: true;
  repo: string;
}
export interface ShapeStatsTotals {
  executions: U64;
  total_nanos: U64;
  errors: U64;
}
export interface ShapeStatsRow extends ShapeStatsTotals {
  shape_hex: string;
}
export interface ShapeStatsPage {
  rows: ShapeStatsRow[];
  /** Totals of the rows folded into `(other)`. */
  other: ShapeStatsTotals;
  tracked: number;
  truncated: boolean;
}

// ── online backup ───────────────────────────────────────────────────

export interface StartBackupOp {
  start_backup: true;
  /** Destination root on the server. */
  to: string;
}
export interface BackupStatusOp {
  backup_status: true;
}
export interface CancelBackupOp {
  cancel_backup: true;
}
export interface StartBackupReceipt {
  backup_id: string;
  destination: string;
}
export interface BackupRepoProgress {
  repo: string;
  bytes_hashed: U64;
  files_hashed: U64;
}
export interface BackupProgress {
  stage: string;
  failed_stage?: string | null;
  started_at_unix_ns: string;
  per_repo: BackupRepoProgress[];
  last_error?: string | null;
}
export interface BackupLastRun {
  started_at_unix_ns: string;
  result: string;
  stage: string;
  reason?: string | null;
}
export interface BackupScheduleRuns {
  scheduled_started: U64;
  scheduled_skipped_busy: U64;
  scheduled_skipped_window: U64;
  scheduled_failed: U64;
  scheduled_completed: U64;
  failure_streak: U64;
  retention_deleted: U64;
  retention_failed: U64;
}
export interface BackupSchedule {
  enabled: boolean;
  interval_seconds: U64;
  window?: string | null;
  keep_last: U64;
  run_on_start: boolean;
  next_run_unix_ns?: string | null;
  last_run?: BackupLastRun | null;
  runs: BackupScheduleRuns;
}
export interface BackupStatusReceipt {
  backup_id: string;
  destination: string;
  dest_dir?: string | null;
  started_at_unix_ns: string;
  running: boolean;
  cancel_requested: boolean;
  stage: string;
  progress: BackupProgress;
  excluded_repos: string[];
  repos_in_snapshot: U64;
  repos_created_during: U64;
  last_error?: string | null;
  schedule?: BackupSchedule | null;
}
export interface CancelBackupReceipt {
  cancelled: boolean;
}

// ── online logical export ───────────────────────────────────────────

/** Scope of an export of the database the batch runs on. */
export interface ExportScope {
  repo?: string;
  table?: string;
  schemaOnly?: boolean;
  includeArtifacts?: boolean;
}
export interface StartExportOp {
  start_export: true;
  database: string;
  repo?: string;
  table?: string;
  schema_only?: boolean;
  include_artifacts?: boolean;
}
export interface ExportStatusOp {
  export_status: true;
}
export interface CancelExportOp {
  cancel_export: true;
}
export interface ExportStartReceipt {
  export_id: string;
}
export type ExportPhase = 'waiting_for_gate' | 'exporting' | 'verifying' | 'done' | 'failed' | 'cancelled';
export type ExportFailure = 'timed_out' | 'unsupported_content' | 'io' | 'verification' | 'internal';
export interface ExportStatusReceipt {
  export_id: string;
  phase: ExportPhase;
  sections: U64;
  items: U64;
  bytes: U64;
  /** Set once `phase` is `done`: a name inside the server's export root. */
  artifact_name?: string | null;
  failure?: ExportFailure | null;
}
export interface ExportCancelReceipt {
  cancelled: boolean;
}

export type OperatorOp =
  | CancelRequestOp
  | CancelTxOp
  | CancelCursorAdminOp
  | ListShapeStatsOp
  | ResetShapeStatsOp
  | StartBackupOp
  | BackupStatusOp
  | CancelBackupOp
  | StartExportOp
  | ExportStatusOp
  | CancelExportOp;

// ── top-level requests: operator status and point read ──────────────

export interface OperatorStatusRequest {
  op: 'status';
}
/** `DbRequest::GetRecord`; the client adds the repo's scope fence. */
export interface GetRecordRequest {
  op: 'get_record';
  db: string;
  repo: string;
  table: string;
  /** The 16-byte record id (`_id` is its base58 form). */
  key: Uint8Array;
}

export interface StatusReplication {
  db: string;
  repo: string;
  /** Merged, non-authoritative gap aggregate. */
  gap_versions_merged: U64;
  age: U64 | null;
  receipt_age_ns: U64 | null;
}
export interface StatusWal {
  backend_mem: boolean;
  watermark_w: U64;
  recoverable_through: U64;
  pending_versions: U64;
  first_pending_version: U64 | null;
  first_pending_age_ns: U64 | null;
  sync_now_calls: U64;
  sync_rounds: U64;
  sync_coalesced: U64;
  sync_errors: U64;
  sync_duration_ns: U64;
}
export interface StatusRepository {
  db: string;
  repo: string;
  effective: DurabilityOverride;
  stored: DurabilityOverride | null;
  wal: StatusWal;
}
export interface OperatorStatus {
  server_version: string;
  format_epoch: U64;
  stamp_outcome:
    | 'created' | 'adopted' | 'unchanged' | 'version_updated' | 'inspected_stampless' | 'inspected_older';
  uptime_ms: U64;
  role: 'follower' | 'unknown';
  node_id: string | null;
  replication: StatusReplication[];
  repositories: StatusRepository[];
}
