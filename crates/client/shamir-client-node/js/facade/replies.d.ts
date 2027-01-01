/**
 * The shapes of what the client returns; re-exported by `wrapper.d.ts`.
 *
 * Declared here, not taken from `@shamir/client`: that peer is optional.
 * Integers are `number` while exact, else `bigint` (`U64`); `tx_id` of a
 * transaction, `snapshot_version`, the commit version, the positions of a
 * `VisibilityState` and `seq`, `offset`, `time_ns`, `ring_id` of the server's
 * logs are always a `bigint`. Field names are the ones of the wire.
 */

import type { CancelOutcome, FieldFault } from '../wrapper.js';

export interface GrantWireFault {
  /** Exact code or its retained unknown-fault label. */
  readonly code: number | `unknown_fault(${string})`;
  /** Exact `u64` repository scope. */
  readonly repo?: U64;
  /** Fault context remains arrays of exact u64 members. */
  readonly path?: readonly U64[];
  /** Exact `u64` op slots are always `bigint` here. */
  readonly opTrace?: readonly bigint[];
  /** Row index supports the whole u64 range. */
  readonly rowIndex?: U64;
  /** Column number supports the whole u64 range. */
  readonly column?: U64;
  /** Iteration index supports the whole u64 range. */
  readonly iterationIndex?: U64;
  /** Grammar member supports the whole u64 range. */
  readonly grammarMember?: U64;
  /** Numeric limit supports the whole u64 range. */
  readonly numericLimit?: U64;
  /** `WireFault` leaf lists stop at one level. */
  readonly faults?: readonly GrantWireFault[];
}

export interface SubscribeGrant {
  readonly subscriptionGrant: true;
  /** This `u64` source count remains bigint, even when small. */
  readonly sourcesCount: bigint;
  /** `sub` is present on success and absent on a refusal. */
  readonly sub?: U64;
  /** Exact returned fault for a refused subscribe. */
  readonly error?: GrantWireFault;
  /** Optional `lineage_id` and `history_epoch` identify the repository. */
  readonly lineageId?: string;
  /** Optional epoch paired with `lineageId`; always `bigint` here. */
  readonly historyEpoch?: bigint;
}

export interface UnsubscribeGrant {
  readonly unsubscribeGrant: true;
  readonly subId: U64;
}

export interface NamedSubscribeGrant {
  /** Node-named grants use the same identity members as SubscribeGrant. */
  readonly subscriptionGrant: boolean;
  readonly sourcesCount: U64;
  readonly sub?: U64;
  readonly error?: unknown;
  /** Optional identity fields use the wire's snake-case names here. */
  readonly lineage_id?: string;
  /** Epoch is exact and remains `bigint` in named reply values. */
  readonly history_epoch?: bigint;
}

export type SubscriptionGrantValue = SubscribeGrant | UnsubscribeGrant;

export type { GrantWireFault, SubscribeGrant, SubscriptionGrantValue, UnsubscribeGrant, NamedSubscribeGrant };

export type U64 = bigint | number;

/** A value tree returned by a query or stored call, never a grant. */
export type WireValue = null | boolean | number | bigint | string | Uint8Array | WireValue[] | { [key: string]: WireValue };

/** One record by field names; `_id` is the server's, where the row has one. */
export interface Row {
  _id?: string;
  [field: string]: unknown;
}

/** A position that is not visible yet is `pending`. */
export type VisibilityState =
  | { state: 'visible' }
  | { state: 'pending'; reason: 'timeout' | 'reopen_required'; visible_through: bigint; blocking_version: bigint };

/** The visibility of a receipt or of `db.tx`. */
export type SettledVisibility = VisibilityState;

export interface TransactionInfo {
  /** An identifier over the whole u64 range: a `bigint`, also when small. */
  tx_id: bigint;
  status: 'committed' | 'aborted' | 'indeterminate';
  /** Stable code of an abort. */
  reason?: string;
  /** Per-field refusals behind `reason`. */
  faults?: readonly FieldFault[];
  /** Numeric code of the operation that aborted. */
  abort_code?: number;
  /** A published commit error; the status stays `committed`. */
  error?: string;
  /** A position over the whole u64 range: a `bigint`, also when small. */
  snapshot_version?: bigint;
  /** Absent when aborted. */
  commit_version?: bigint;
  materialized: boolean;
  /** Present exactly when committed. */
  visibility?: VisibilityState;
}

export interface CommittedTransaction extends TransactionInfo {
  status: 'committed';
  visibility: VisibilityState;
}

/** A committed transaction whose positions are exact `bigint`s (receipts, `db.tx`). */
export interface SettledTransaction extends CommittedTransaction {
  visibility: SettledVisibility;
}

export interface TxOpened {
  tx_handle: U64;
  snapshot_version: bigint;
  isolation: string;
  /** Effective server idle timeout in seconds; omitted by older servers. */
  idle_timeout_secs?: bigint;
  /** Effective server absolute lifetime in seconds; omitted by old servers. */
  lifetime_secs?: bigint;
}

export interface QueryStats {
  index_used: string | null;
  records_scanned: U64;
  records_returned: U64;
  execution_time_us: U64;
}

export interface PaginationInfo {
  total_count?: U64;
  total_pages?: U64;
  current_page?: U64;
  page_size?: U64;
  has_next: boolean;
  has_prev: boolean;
}

export interface ExplainPlan {
  plan_type:
    | 'KeysetSeek' | 'OrderLimitFast' | 'Index2' | 'IndexScan' | 'SortedIndexScan'
    | 'AndRangeIndexScan' | 'CounterShortcut' | 'MinMaxIndex' | 'FullScan';
  index_used?: string;
  estimated_rows?: U64;
}

export type DdlOpState =
  | 'in_progress'
  | 'unknown'
  | { succeeded: { completed_at: U64 } }
  | { succeeded_via_crash_recovery: { completed_at_restart: U64 } }
  | { failed: { fault: unknown } };

export type DdlOpKind =
  | 'other'
  | { create_hash_index: { index_name: string; table_name: string } }
  | { create_unique_hash_index: { index_name: string; table_name: string } }
  | { drop_hash_index: { index_name: string } }
  | { drop_unique_hash_index: { index_name: string } }
  | { rename_hash_index: { old_name: string; new_name: string } }
  | { rename_unique_hash_index: { old_name: string; new_name: string } }
  | { drop_index2: { index_name: string } }
  | { drop_sorted_index: { index_name: string } }
  | { rename_sorted_index: { old_name: string; new_name: string } }
  | { rename_index2: { old_name: string; new_name: string } };

export interface DdlOpStatus {
  op_id: string;
  kind: DdlOpKind;
  state: DdlOpState;
}

/** The result of one operation of a batch. */
export interface QueryResult {
  records: Row[];
  stats?: QueryStats;
  pagination?: PaginationInfo;
  value?: WireValue | SubscriptionGrantValue | NamedSubscribeGrant;
  explain?: ExplainPlan;
  /** Set when `when` (or a skipped dependency) stopped the operation. */
  skipped?: boolean;
  /** Aligned with `records`; only for a read `with_version`. */
  versions?: U64[];
  corrupt_records?: { table: string; id: string }[];
  /** The implicit commit of a write. */
  receipt?: CommittedTransaction;
  op_id?: string;
  ddl_status?: DdlOpState;
}

export interface BatchResponse {
  /** The id of the request. */
  id: unknown;
  /** Batch responses carry results under the public operation aliases. */
  results: Record<string, QueryResult>;
  execution_plan: string[][];
  edge_provenance?: Record<string, Record<string, 'explicit' | 'data_flow' | 'both'>>;
  execution_time_us: U64;
  transaction?: TransactionInfo;
}

export interface CursorPageReply {
  kind: 'cursor_page';
  cursor_id: U64;
  has_more: boolean;
  page: QueryResult;
}

export interface CursorClosedReply {
  kind: 'cursor_closed';
  cursor_id: U64;
}

export type CursorReply = CursorPageReply | CursorClosedReply;

/**
 * The data of a push with field names. A member that a variant lacks is
 * declared absent, so it can be read without narrowing on `variant`.
 */
export type PushData =
  | {
      /** `keys` pushes carry no `value`. */
      variant: 'records' | 'keys';
      table: string;
      op: 'put' | 'delete';
      key: unknown;
      value?: WireValue;
      commitVersion: bigint;
      sourceOrdinal: U64;
      incarnation?: Uint8Array;
      code?: undefined;
      response?: undefined;
    }
  | {
      variant: 'reactive-success';
      response: BatchResponse;
      table?: undefined;
      op?: undefined;
      key?: undefined;
      value?: undefined;
      code?: undefined;
    }
  | {
      variant: 'reactive-error';
      code: string;
      table?: undefined;
      op?: undefined;
      key?: undefined;
      value?: undefined;
      response?: undefined;
    };

export interface AuthKeyView {
  kid: string;
  algorithm: 'ed25519';
  public_key: Uint8Array;
  fingerprint: string;
  label: string;
  created_at_ns: U64;
  revoked_at_ns: U64 | null;
  credential_version: U64;
}

export interface AuthKeysListed {
  kind: 'auth_keys_listed';
  keys: AuthKeyView[];
}

export interface AuthKeyEnrollmentChallenge {
  kind: 'auth_key_enrollment_challenge';
  challenge_id: string;
  nonce: Uint8Array;
  expires_at_ns: U64;
}

export type ActivityRow =
  | {
      kind: 'session';
      session_handle: U64;
      user: string;
      transport: string;
      created_at_ns: U64;
      idle_ns: U64;
      open_transactions: number;
      open_cursors: number;
    }
  | {
      kind: 'request';
      request_exec_id: U64;
      session_handle?: U64;
      user: string;
      db: string;
      op_kind: string;
      state:
        | 'running' | 'done' | 'committing' | 'cancelled'
        | 'waiting_lock' | 'waiting_visibility' | 'waiting_budget';
      elapsed_ns: U64;
    }
  | {
      kind: 'transaction';
      tx_handle: U64;
      session_handle: U64;
      user: string;
      state: 'active' | 'awaiting_commit' | 'expired_pending_reap';
      idle_ns: U64;
    }
  | {
      kind: 'cursor';
      cursor_id: U64;
      session_handle: U64;
      user: string;
      table: string;
      pinned_version: U64;
      open_ns: U64;
    };

export interface ActivityPage {
  rows: ActivityRow[];
  continuation?: string;
}

export interface ShapeStatsTotals {
  executions: U64;
  total_nanos: U64;
  errors: U64;
}

export interface ShapeStatsPage {
  rows: (ShapeStatsTotals & { shape_hex: string })[];
  /** Totals of the rows folded into `(other)`. */
  other: ShapeStatsTotals;
  tracked: number;
  truncated: boolean;
}

export type LogLevel = 'trace' | 'debug' | 'info' | 'warn' | 'error';

export interface LogRecord {
  /** Number of a line in memory; one that comes again on the next page has the same. */
  seq?: bigint;
  /** Where a line of the file begins, in bytes. */
  offset?: bigint;
  /** Nanoseconds since the Unix epoch; absent when the line does not tell. */
  time_ns?: bigint;
  level: LogLevel;
  target: string;
  message: string;
  /** The line was too long for the memory and is cut. */
  truncated: boolean;
}

/** An empty page may have a `continuation`: only a missing one ends the walk. */
export interface ReadLogReply {
  records: LogRecord[];
  continuation?: string;
  /** Identity of the lines in memory, another one after every start; absent for the file. */
  ring_id?: bigint;
  /** Lines after the continuation of the request that are gone from the memory. */
  lost: U64;
  /** The continuation is of an earlier start: the page begins at the oldest line of this one. */
  restarted: boolean;
  /** What happened to the file while it was read; after `rotated` begin again without a continuation. */
  file_change?: 'rotated' | 'unavailable';
  damaged_lines: U64;
  too_long_lines: U64;
  bytes_read: U64;
  /**
   * Older matching lines in memory were left out by the limit or the size of the
   * reply; no continuation leads to them.
   */
  truncated: boolean;
}

/** Without its authentication codes; the read does not verify their chain. */
export interface AuditRecord {
  seq: bigint;
  /** Nanoseconds since the Unix epoch. */
  time_ns: bigint;
  event: string;
  transport: string;
  user: string;
  ip_subnet: string;
  /** Eight bytes, or none for an event outside of a session. */
  session_id_prefix: Uint8Array;
  result: string;
  /** What the event says beyond the members above, usually an object; `null` when nothing. */
  details: unknown;
}

/** An empty page may have a `continuation`: only a missing one ends the walk. */
export interface ReadAuditReply {
  records: AuditRecord[];
  continuation?: string;
  damaged_lines: U64;
  too_long_lines: U64;
  damaged_files: string[];
  unreadable_files: string[];
  bytes_read: U64;
}

/** A counter and a gauge have a `value`; histogram and summary `sum` and `count` beside their list. */
export interface MetricSample {
  name: string;
  labels: { name: string; value: string }[];
  kind: 'counter' | 'gauge' | 'histogram' | 'summary';
  /** A gauge may be infinite or `NaN`. */
  value?: { counter: U64 } | { gauge: number };
  /** The last bucket has no `upper_bound`; each count includes the smaller buckets. */
  buckets?: { upper_bound?: number; count: U64 }[];
  sum?: number;
  count?: U64;
  quantiles?: { quantile: number; value: number }[];
}

export interface ServerMetricsReply {
  samples: MetricSample[];
  /** Samples that match, also those beyond the limit. */
  total: U64;
  truncated: boolean;
}

export interface DurabilityOverride {
  wal_commit?: 'buffered' | 'synced';
  wal_retention_max_bytes?: U64 | string;
  on_wal_retention_exceeded?: 'refuse_writes' | 'declare_gap';
  replication_serve?: 'durable' | 'completed_reseed';
  changelog_retention_max_age_secs?: U64 | string;
  changelog_retention_max_bytes?: U64 | string;
}

export interface OperatorStatus {
  server_version: string;
  format_epoch: U64;
  stamp_outcome:
    | 'created' | 'adopted' | 'unchanged' | 'version_updated' | 'inspected_stampless' | 'inspected_older';
  uptime_ms: U64;
  role: 'follower' | 'unknown';
  node_id: string | null;
  replication: {
    db: string;
    repo: string;
    gap_versions_merged: U64;
    age: U64 | null;
    receipt_age_ns: U64 | null;
  }[];
  repositories: {
    db: string;
    repo: string;
    effective: DurabilityOverride;
    stored: DurabilityOverride | null;
    wal: {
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
    };
  }[];
}

export interface StartBackupReceipt {
  backup_id: string;
  destination: string;
}

/** The last backup of the server. */
export interface BackupStatusReceipt {
  backup_id: string;
  destination: string;
  dest_dir?: string | null;
  started_at_unix_ns: string;
  running: boolean;
  cancel_requested: boolean;
  stage: string;
  progress: {
    stage: string;
    failed_stage?: string | null;
    started_at_unix_ns: string;
    per_repo: { repo: string; bytes_hashed: U64; files_hashed: U64 }[];
    last_error?: string | null;
  };
  excluded_repos: string[];
  repos_in_snapshot: U64;
  repos_created_during: U64;
  last_error?: string | null;
  schedule?: {
    enabled: boolean;
    interval_seconds: U64;
    window?: string | null;
    keep_last: U64;
    run_on_start: boolean;
    next_run_unix_ns?: string | null;
    last_run?: { started_at_unix_ns: string; result: string; stage: string; reason?: string | null } | null;
    runs: {
      scheduled_started: U64;
      scheduled_skipped_busy: U64;
      scheduled_skipped_window: U64;
      scheduled_failed: U64;
      scheduled_completed: U64;
      failure_streak: U64;
      retention_deleted: U64;
      retention_failed: U64;
    };
  } | null;
}

/** One request in the named form: `arguments` of the tool `request` of a mcp-jack client. */
export interface NamedRequest {
  readonly op: string;
  readonly [member: string]: unknown;
}

/** What `fromNamedReply` resolves with, told apart by `kind`; a refusal is thrown. */
export type NamedReply =
  | { kind: 'pong' | 'shape_stats_reset' | 'change_password_ok' }
  | { kind: 'batch' | 'tx_batch'; response: BatchResponse }
  | CursorPageReply
  | CursorClosedReply
  | ({ kind: 'tx_opened' } & TxOpened)
  /** Always a committed one: any other is a refusal. */
  | { kind: 'tx_committed'; transaction: CommittedTransaction }
  | { kind: 'tx_rolled_back'; tx_handle: U64 }
  | { kind: 'visibility_observed'; version: bigint; visibility: VisibilityState }
  | { kind: 'record'; record: Row }
  | { kind: 'ddl_op_status'; status: DdlOpStatus | null }
  | { kind: 'cancel_outcome'; outcome: CancelOutcome }
  | { kind: 'status'; status: OperatorStatus }
  | { kind: 'activity_page'; page: ActivityPage }
  | { kind: 'shape_stats_page'; page: ShapeStatsPage }
  | ({ kind: 'read_log' } & ReadLogReply)
  | ({ kind: 'read_audit' } & ReadAuditReply)
  | ({ kind: 'server_metrics' } & ServerMetricsReply)
  | { kind: 'user_created'; name: string; user_id: Uint8Array }
  | { kind: 'superuser_set' | 'replicator_set'; user: string; on: boolean }
  | { kind: 'sessions_ended'; count: number }
  | AuthKeysListed
  | AuthKeyEnrollmentChallenge
  | { kind: 'auth_key_added'; key: AuthKeyView }
  | { kind: 'auth_key_revoked'; kid: string }
  /** Of clients with a connection; mcp-jack does not carry these. */
  | {
      kind: 'repl' | 'change_password_challenge' | 'rest_session_opened' | 'rest_nonces_issued';
      [member: string]: unknown;
    };
