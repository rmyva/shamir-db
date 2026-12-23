/**
 * DDL misc builders — retention/history, buffer config, migrations status,
 * interner and list operations. Split out of the former monolithic
 * `builders/ddl.ts`.
 */

import type {
  HmacSigner,
  Retention,
  PurgeScope,
  BufferConfigDto,
  BufferConfigPatch,
  SetBufferConfigOp,
  GetBufferConfigOp,
  AlterBufferConfigOp,
  MigrationStatusOp,
  SetRetentionOp,
  PurgeHistoryOp,
  ChangesSinceOp,
  InternerDumpOp,
  InternerTouchOp,
  ListOp,
} from '../../types/schema/ddl.js';
import type {
  StartBackupOp,
  BackupStatusOp,
  CancelBackupOp,
  ExportScope,
  StartExportOp,
  ExportStatusOp,
  CancelExportOp,
} from '../../types/access/operator.js';
import { repoOrDefault } from './ddl-schema.js';
import { canonicalBatchOp } from '../../protocol/hmac.js';


/** Retention helper: CurrentOnly — no history retained. */
export function currentOnly(): Retention {
  return { max_count: 0 };
}

// ── Purge-scope constructors ────────────────────────────────────────

/** Purge history older than an epoch-millis timestamp. */
export function olderThan(timestamp: number): PurgeScope {
  return { older_than: { timestamp } };
}

/** Purge history older than this age (seconds). */
export function olderThanAge(age_secs: number): PurgeScope {
  return { older_than_age: { age_secs } };
}

/** Persist a full buffer config for a table. */
export function setBufferConfig(
  table: string,
  config: BufferConfigDto,
  opts?: { repo?: string },
): SetBufferConfigOp {
  return {
    set_buffer_config: table,
    repo: repoOrDefault(opts?.repo),
    config,
  };
}

/** Read the persisted buffer config for a table. */
export function getBufferConfig(
  table: string,
  opts?: { repo?: string },
): GetBufferConfigOp {
  return {
    get_buffer_config: table,
    repo: repoOrDefault(opts?.repo),
  };
}

/** Partial-update buffer config knobs. */
export function alterBufferConfig(
  table: string,
  patch: BufferConfigPatch,
  opts?: { repo?: string },
): AlterBufferConfigOp {
  return {
    alter_buffer_config: table,
    repo: repoOrDefault(opts?.repo),
    patch,
  };
}

// ── Online backup and logical export (superuser, node-local) ────────

/** Start an online backup into the destination root `to` on the server. */
export function startBackup(to: string): StartBackupOp {
  return { start_backup: true, to };
}

/** Status of the running (or last finished) online backup. */
export function backupStatus(): BackupStatusOp {
  return { backup_status: true };
}

/** Cancel the running online backup. */
export function cancelBackup(): CancelBackupOp {
  return { cancel_backup: true };
}

/** Start a logical export of `database`; it must be the database the batch runs on. */
export function startExport(database: string, scope: ExportScope = {}): StartExportOp {
  const op: StartExportOp = { start_export: true, database };
  if (scope.repo !== undefined) op.repo = scope.repo;
  if (scope.table !== undefined) op.table = scope.table;
  if (scope.schemaOnly) op.schema_only = true;
  if (scope.includeArtifacts) op.include_artifacts = true;
  return op;
}

/** Status of this session's export job. */
export function exportStatus(): ExportStatusOp {
  return { export_status: true };
}

/** Cancel this session's export job. */
export function cancelExport(): CancelExportOp {
  return { cancel_export: true };
}

/** Query migration status by ID, or list all active migrations. */
export function migrationStatus(
  idOrEmpty: string,
): MigrationStatusOp {
  return { migration_status: idOrEmpty };
}

/**
 * Change a live table's history-retention policy (HMAC-gated). The server
 * stores it with the table; a replication follower keeps its own.
 * canonical v2 encodes the complete operation DTO.
 */
export function setRetention(
  signer: HmacSigner,
  dbInUse: string,
  table: string,
  retention: Retention,
  opts?: { repo?: string },
): SetRetentionOp {
  const repo = repoOrDefault(opts?.repo);
  const canonical = canonicalBatchOp(dbInUse, { set_retention: table, repo, retention });
  return {
    set_retention: table,
    repo,
    retention,
    hmac: signer.hmacTagHex(canonical),
  };
}

/**
 * Imperative history purge for a table (HMAC-gated) — irreversible
 * audit-trail loss. Canonical v2 encodes the complete operation DTO.
 */
export function purgeHistory(
  signer: HmacSigner,
  dbInUse: string,
  table: string,
  scope: PurgeScope,
  opts?: { repo?: string },
): PurgeHistoryOp {
  const repo = repoOrDefault(opts?.repo);
  const canonical = canonicalBatchOp(dbInUse, { purge_history: table, repo, scope });
  return {
    purge_history: table,
    repo,
    scope,
    hmac: signer.hmacTagHex(canonical),
  };
}

/** One-shot "changes since version V" read. */
export function changesSince(
  cursor: number | bigint,
  opts?: { repo?: string; limit?: number; incarnations?: boolean },
): ChangesSinceOp {
  const op: ChangesSinceOp = {
    changes_since: cursor,
    repo: repoOrDefault(opts?.repo),
  };
  if (opts?.limit !== undefined) op.limit = opts.limit;
  if (opts?.incarnations) op.incarnations = true;
  return op;
}

/**
 * Dump a repo's interner dictionary (id → name). `interner_dump` defaults
 * to "main" and is always present on the wire; `since` is omitted unless
 * set (delta-refresh cursor — only entries with id > `since`).
 */
export function internerDump(
  opts?: { repo?: string; since?: number; incarnation?: Uint8Array },
): InternerDumpOp {
  const op: InternerDumpOp = {
    interner_dump: repoOrDefault(opts?.repo),
  };
  if (opts?.since != null) op.since = opts.since;
  if (opts?.incarnation !== undefined) op.incarnation = opts.incarnation;
  return op;
}

/**
 * Register field NAMES in a repo's interner (idempotent — returns the
 * name → id mapping). `interner_touch` defaults to "main".
 */
export function internerTouch(
  names: string[],
  opts?: { repo?: string; incarnation?: Uint8Array },
): InternerTouchOp {
  const op: InternerTouchOp = {
    interner_touch: repoOrDefault(opts?.repo),
    names,
  };
  // The server's fence of the repo's dictionary (`client.dictionaries.incarnationOf`).
  if (opts?.incarnation !== undefined) op.incarnation = opts.incarnation;
  return op;
}

// ── List ops ────────────────────────────────────────────────────────

export function listDatabases(): ListOp {
  return { list: 'databases' };
}

export function listRepos(): ListOp {
  return { list: 'repos' };
}

export function listTables(opts?: { repo?: string }): ListOp {
  return { list: 'tables', repo: repoOrDefault(opts?.repo) };
}

export function listIndexes(
  table: string,
  opts?: { repo?: string },
): ListOp {
  return { list: 'indexes', table, repo: repoOrDefault(opts?.repo) };
}

export function listUsers(): ListOp {
  return { list: 'users' };
}
