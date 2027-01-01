/**
 * Typed DB error surface for the TS client.
 *
 * The server sends a rich error-code vocabulary in `DbResponse::Error { code,
 * message }` (see `crates/query/shamir-query-types/src/wire/db_message.rs` and the
 * `shamir-server` `db_handler`). Historically the TS ws-client collapsed this
 * into a single interpolated `Error` string, forcing callers to regex the
 * message to tell a retryable failure (timeout / lock / tx-conflict) from a
 * fatal one (validation / permission). {@link ShamirDbError} preserves the
 * typed `code` and a `retryable` classification so callers branch on
 * properties, not string matching.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { UncommittedTransaction } from '../types/write/batch.js';
import type { SubId } from '../types/stream/subscribe.js';
import { wireFaultLabelFromCode } from './wire-dict/primitives/fault-codes.js';

/**
 * Numeric WireFault contract (FK1 §15): the server error reply carries ONLY
 * numeric members (code, field path, nested faults) — the design forbids free
 * text on the wire (`wire/scalars/wire_fault.rs` has no `message`). The SDK renders
 * readable prose LOCALLY from this single code -> text table; no consumer
 * may rely on server-provided error text.
 */
export const FAULT_CODE_TEXT: Readonly<Record<string, string>> = Object.freeze({
  invalid_request: 'Invalid request',
  unknown_field_id: 'Unknown field id',
  dictionary_mismatch: 'Dictionary mismatch',
  access_denied: 'Access denied',
  interner_quota_exceeded: 'Interner quota exceeded',
  bad_slot: 'Bad slot',
  validation: 'Validation failed',
  unique_violation: 'Unique violation',
  fk_violation: 'Foreign key violation',
  unsupported_operation: 'Unsupported operation',
  internal: 'Internal error',
  conflicting_binding: 'Conflicting binding',
  missing_binding: 'Missing binding',
  ambiguous_output: 'Ambiguous output',
  wal_durability: 'WAL durability failure',
  tx_conflict: 'Transaction conflict',
  version_conflict: 'Version conflict',
  wal_requires_reopen: 'WAL requires reopen',
  wal_outcome_unknown: 'WAL outcome unknown',
  wal_retention_exceeded: 'WAL retention limit exceeded',
  commit_admission_refused: 'Commit admission refused',
  cancelled: 'Cancelled',
  table_rename_in_progress: 'Table is frozen while a rename is in progress; retry after it completes',
  call_in_tx_not_supported: 'Call inside a transaction is not supported',
  unbound_param: 'Unbound parameter',
  tx_expired: 'Transaction expired',
  skip_aborted: 'Skipped op aborted',
  as_of_future_version: 'As-of version is in the future',
  as_of_below_history_floor: 'As-of point is older than the kept history',
  as_of_reopen_required: 'As-of read requires reopen',
  visibility_future_version: 'Visibility version is in the future',
  visibility_wait_invalid: 'Invalid visibility wait',
  write_committed_visibility_pending: 'Write committed but visibility is pending',
  resync_required: 'Resynchronization required',
  as_of_visibility_timeout: 'As-of visibility wait timed out',
  cursor_expired: 'Cursor expired',
  cursor_limit_exceeded: 'Cursor limit exceeded',
  cursor_page_too_large: 'Cursor page too large',
  cursor_temporal_not_supported: 'Cursor temporal navigation not supported',
  unknown_db: 'Unknown database',
  unknown_repo: 'Unknown repository',
  unknown_table: 'Unknown table',
  cursor_not_found: 'Cursor not found',
  not_found: 'Not found',
  exists: 'Already exists',
  still_referenced: 'Still referenced',
  online_export_not_found: 'Online export not found',
  online_export_unavailable: 'Online export unavailable',
  online_export_already_running: 'Online export already running',
  online_export_scope_unavailable: 'Online export scope unavailable',
  backup_already_running: 'Backup already running',
  backup_unavailable: 'Backup unavailable',
  replication_destination_bound: 'Replication destination bound',
  replication_destination_quarantined: 'Replication destination quarantined',
  pending_creation_barrier: 'Subscription creation pending',
  index_drain_in_progress: 'Index drain in progress',
  server_shutting_down: 'Server shutting down',
  result_too_large: 'Result too large',
  schema_migration_in_progress: 'A schema migration is in progress',
  schema_migration_in_doubt: 'A schema migration is unresolved',
  schema_migration_checksum_mismatch: 'Schema migration checksum mismatch',
  schema_migration_gap: 'Schema migration ordinal gap',
  schema_migration_predecessor_mismatch: 'Schema migration predecessor mismatch',
  schema_migration_follower_read_only: 'Schema migrations are refused on a follower',
  schema_migration_durability_unavailable: 'Schema migration journal is unavailable',
  schema_migration_postcondition_failed: 'Schema migration postcondition failed',
  schema_migration_identity_mismatch: 'Schema migration targets a different database',
  schema_migration_operation_deferred: 'Schema migration operation is deferred',
  server_busy: 'Server busy',
  user_exists: 'User already exists',
  tx_not_found: 'Transaction handle not found',
  tx_too_large: 'Transaction too large',
  tx_handle_conflict: 'Transaction handle conflict',
  timeout: 'Execution time budget exceeded',
  lock_timeout: 'Lock timeout',
  read_only_replica: 'Node is a read-only replica',
  online_backup_follower_read_only: 'Online backup control is refused on a follower',
  permission_denied: 'Permission denied',
  hmac_required: 'HMAC tag required',
  hmac_mismatch: 'HMAC tag mismatch',
  invalid_owner: 'Invalid owner or group',
  backup_invalid_destination: 'Invalid backup destination',
  backup_io_error: 'Backup I/O error',
  nesting_too_deep: 'The request is nested past a server limit; simplify it',
  missing_required: 'Required field missing',
  type_mismatch: 'Field type mismatch',
  out_of_range: 'Value out of range',
  not_in_enum: 'Value not in the allowed set',
  wrong_length: 'Wrong length',
  too_short: 'Value too short',
  too_long: 'Value too long',
  null_not_allowed: 'Null not allowed',
  bad_format: 'Bad format',
  compare_violation: 'Field comparison violated',
  fk_requires_index: 'Foreign key requires an index',
  unique_requires_index: 'Unique rule requires an index',
  rename_index_failed: 'Index rename failed',
  cross_family_collision: 'Index name exists in several index families',
  repository_replaced: 'Repository replaced while the batch was running',
  gateway_op_disallowed: 'Operation not allowed from a function',
  invalid_username: 'Invalid username',
  tx_already_open: 'A transaction is already open',
  tx_wrong_db: 'Transaction belongs to another database',
  tx_wrong_repo: 'Transaction belongs to another repository',
  unknown_repo_scope: 'Repository missing from the request scopes',
  buffer_config_no_effect: 'Buffer configuration would have no effect',
  cursor_id_conflict: 'Cursor id conflict',
  unsupported_query_version: 'Unsupported query language version',
  transaction_aborted: 'Transaction aborted',
  tx_rollback_only: 'Roll back the transaction and start again',
});

/** Local prose for a wire fault code; unknown labels render verbatim.
 * `limit` is the fault's `numeric_limit` member, when the server named one. */
export function dbFaultDetail(code: string, limit?: unknown): string {
  const text = FAULT_CODE_TEXT[code] ?? code;
  return typeof limit === 'number' || typeof limit === 'bigint' ? `${text} (limit ${limit})` : text;
}

/**
 * What a refused request left: nothing, all of it (only a later step failed),
 * or nobody knows, so read before anything is repeated.
 */
export type RequestOutcome = 'not_applied' | 'applied' | 'unknown';

/** Required client recovery action for the dedicated M1 wire fault codes. */
export type FaultClientAction =
  | 'correct_or_refresh_selection'
  | 'refresh_schema_or_correct_table'
  | 'discard_handle'
  | 'refresh_handle'
  | 'inspect_or_idempotent'
  | 'remove_dependencies_or_cascade'
  | 'check_availability'
  | 'inspect_or_wait_job'
  | 'refresh_or_backoff'
  | 'refresh_state'
  | 'resolve_binding'
  | 'quarantine_recovery'
  | 'finish_pending_creation'
  | 'wait_for_transition'
  | 'reconnect_and_reconcile'
  | 'reduce_result_size'
  | 'reconcile_migration'
  | 'correct_migration_set'
  | 'connect_to_primary'
  | 'retry_with_backoff'
  | 'check_privileges'
  | 'sign_request'
  | 'simplify_request'
  | 'correct_record'
  | 'create_index'
  | 'rollback_and_restart';

/** Required client action per dedicated fault label (codes 38 and up). */
export const FAULT_CODE_CLIENT_ACTION: Readonly<Record<string, FaultClientAction>> = Object.freeze({
  unknown_db: 'correct_or_refresh_selection',
  unknown_repo: 'correct_or_refresh_selection',
  unknown_table: 'refresh_schema_or_correct_table',
  cursor_not_found: 'discard_handle',
  not_found: 'refresh_handle',
  exists: 'inspect_or_idempotent',
  still_referenced: 'remove_dependencies_or_cascade',
  online_export_not_found: 'discard_handle',
  online_export_unavailable: 'check_availability',
  online_export_already_running: 'inspect_or_wait_job',
  online_export_scope_unavailable: 'refresh_or_backoff',
  backup_already_running: 'inspect_or_wait_job',
  backup_unavailable: 'check_availability',
  replication_destination_bound: 'resolve_binding',
  replication_destination_quarantined: 'quarantine_recovery',
  pending_creation_barrier: 'finish_pending_creation',
  index_drain_in_progress: 'wait_for_transition',
  server_shutting_down: 'reconnect_and_reconcile',
  result_too_large: 'reduce_result_size',
  schema_migration_in_progress: 'wait_for_transition',
  schema_migration_in_doubt: 'reconcile_migration',
  schema_migration_checksum_mismatch: 'correct_migration_set',
  schema_migration_gap: 'correct_migration_set',
  schema_migration_predecessor_mismatch: 'refresh_state',
  schema_migration_follower_read_only: 'connect_to_primary',
  schema_migration_durability_unavailable: 'check_availability',
  schema_migration_postcondition_failed: 'reconcile_migration',
  schema_migration_identity_mismatch: 'correct_or_refresh_selection',
  schema_migration_operation_deferred: 'correct_migration_set',
  server_busy: 'retry_with_backoff',
  user_exists: 'inspect_or_idempotent',
  tx_not_found: 'discard_handle',
  tx_too_large: 'discard_handle',
  tx_handle_conflict: 'retry_with_backoff',
  timeout: 'inspect_or_idempotent',
  lock_timeout: 'retry_with_backoff',
  read_only_replica: 'connect_to_primary',
  online_backup_follower_read_only: 'connect_to_primary',
  permission_denied: 'check_privileges',
  hmac_required: 'sign_request',
  hmac_mismatch: 'sign_request',
  invalid_owner: 'correct_or_refresh_selection',
  backup_invalid_destination: 'correct_or_refresh_selection',
  backup_io_error: 'check_availability',
  nesting_too_deep: 'simplify_request',
  missing_required: 'correct_record',
  type_mismatch: 'correct_record',
  out_of_range: 'correct_record',
  not_in_enum: 'correct_record',
  wrong_length: 'correct_record',
  too_short: 'correct_record',
  too_long: 'correct_record',
  null_not_allowed: 'correct_record',
  bad_format: 'correct_record',
  compare_violation: 'correct_record',
  fk_requires_index: 'create_index',
  unique_requires_index: 'create_index',
  rename_index_failed: 'refresh_state',
  cross_family_collision: 'correct_or_refresh_selection',
  repository_replaced: 'refresh_state',
  gateway_op_disallowed: 'simplify_request',
  invalid_username: 'correct_or_refresh_selection',
  tx_already_open: 'discard_handle',
  tx_wrong_db: 'correct_or_refresh_selection',
  tx_wrong_repo: 'discard_handle',
  unknown_repo_scope: 'correct_or_refresh_selection',
  buffer_config_no_effect: 'correct_or_refresh_selection',
  cursor_id_conflict: 'retry_with_backoff',
  unsupported_query_version: 'check_availability',
  transaction_aborted: 'refresh_state',
  tx_rollback_only: 'rollback_and_restart',
  as_of_below_history_floor: 'correct_or_refresh_selection',
  table_rename_in_progress: 'wait_for_transition',
});

/** Required client recovery action for a fault label; undefined for codes 0..=37 and unknown labels. */
export function faultCodeClientAction(code: string): FaultClientAction | undefined {
  return Object.hasOwn(FAULT_CODE_CLIENT_ACTION, code) ? FAULT_CODE_CLIENT_ACTION[code] : undefined;
}

/**
 * Server error codes that are transient — the same request may succeed on a
 * retry (possibly after a backoff, or against the leader for
 * `read_only_replica`). This is the single canonical classification consumed by
 * both the ws-client and (mirrored in Rust) the node binding.
 *
 * - `lock_timeout` — the op exceeded its lock budget.
 * - `tx_conflict` — MVCC/SSI write-conflict; retry the transaction.
 * - `read_only_replica` — the write hit a read-only node; retry against the
 *   leader (a redirect, semantically retryable).
 * - `wal_retention_exceeded` — commit admission refused while the retained
 *   sealed WAL exceeds `durability.wal_retention_max_bytes` under mode
 *   `refuse_writes`; the refusal clears by itself once the drainer truncates
 *   the WAL, then a retried commit succeeds.
 * - `server_busy` — an Argon2 KDF permit could not be acquired before a
 *   user-administration write, or the server takes no further writing batch
 *   now; the refused creation or batch itself made no change, so retrying it
 *   after a backoff is safe (this is not a promise that other operations in a
 *   surrounding batch did not mutate state).
 * - `online_export_scope_unavailable` — new M1 wire-fault label; retry with
 *   bounded backoff.
 * - `index_drain_in_progress` — new M1 wire-fault label; wait for the drain
 *   to finish.
 * - `table_rename_in_progress` — the table is frozen while a table rename is
 *   in progress; the refused request had no effect, so retrying it after the
 *   rename completes (a bounded backoff) succeeds.
 * - `schema_migration_in_progress` — a live migration runner holds the
 *   database; the refused request had no effect.
 * - `schema_migration_follower_read_only` /
 *   `online_backup_follower_read_only` — redirect to the leader, like
 *   `read_only_replica`.
 * - `tx_handle_conflict` — the new handle collided; begin again.
 *
 * NOT here: `timeout`. A batch without a transaction can hit its deadline after
 * some writes were applied, so a blind repeat could apply them twice. The Node
 * binding carries the same set.
 */
export const RETRYABLE_ERROR_CODES: ReadonlySet<string> = new Set([
  'lock_timeout',
  'tx_conflict',
  'read_only_replica',
  'wal_retention_exceeded',
  'server_busy',
  'online_export_scope_unavailable',
  'index_drain_in_progress',
  'schema_migration_in_progress',
  'schema_migration_follower_read_only',
  'tx_handle_conflict',
  'online_backup_follower_read_only',
  'cursor_id_conflict',
  'table_rename_in_progress',
]);

/** `true` if `code` is a transient failure worth retrying. */
export function isRetryableCode(code: string): boolean {
  return RETRYABLE_ERROR_CODES.has(code);
}

/**
 * `true` if `code` is an optimistic-concurrency (CAS) version conflict
 * (FG-2). The caller should re-read the current version, then retry the
 * write with the fresh `expected_version`. NOT in
 * {@link RETRYABLE_ERROR_CODES} because a blind retry without re-reading
 * would fail identically — the caller MUST re-read first.
 */
export function isVersionConflict(err: unknown): boolean {
  return (
    err instanceof ShamirDbError && err.code === 'version_conflict'
  );
}

/** `true` when a cursor handle was rejected as not found or expired: discard it. */
export function isCursorHandleLost(err: unknown): boolean {
  return (
    err instanceof ShamirDbError &&
    (err.code === 'cursor_not_found' || err.code === 'cursor_expired')
  );
}

/**
 * One refusal of a refused write. `path` holds field ids of the dictionary of
 * the repo at scope slot `repo`.
 */
export interface FieldFault {
  readonly code: string;
  readonly repo?: number | bigint;
  readonly path?: readonly (number | bigint)[];
  /** Names of `path`, by the dictionary the request declared for `repo`;
   * absent when that dictionary cannot spell every id. */
  fields?: readonly string[];
}

/**
 * The field refusals a decoded wire fault carries: its nested faults, or the
 * fault itself when it names a field. `code` may still be numeric.
 */
export function fieldFaults(fault: unknown): readonly FieldFault[] {
  if (typeof fault !== 'object' || fault === null) return [];
  const { faults, path } = fault as { faults?: unknown; path?: unknown };
  const leaves = Array.isArray(faults) ? faults : path === undefined ? [] : [fault];
  return (leaves as Record<string, unknown>[]).map((leaf) => ({
    code: typeof leaf['code'] === 'number'
      ? wireFaultLabelFromCode(leaf['code']) ?? 'unknown'
      : String(leaf['code']),
    ...(leaf['repo'] !== undefined && { repo: leaf['repo'] as number | bigint }),
    ...(leaf['path'] !== undefined && { path: leaf['path'] as (number | bigint)[] }),
  }));
}

/** Local prose for a refusal: the code text with its bound, then each field
 * refusal. */
export function faultDetail(code: string, faults: readonly FieldFault[], limit?: unknown): string {
  const text = dbFaultDetail(code, limit);
  if (faults.length === 0) return text;
  const leaves = faults.map((fault) =>
    fault.path === undefined ? fault.code : `${fault.code} path=[${fault.path.join(',')}]`,
  );
  return `${text}: ${leaves.join('; ')}`;
}

/**
 * A typed DB-layer error carrying the server's `code` and a `retryable`
 * classification. Thrown/rejected in place of a plain `Error` for every
 * `DbResponse::Error` the server returns.
 *
 * `message` keeps the human-readable `db error [code]: message` form for
 * logging continuity, but callers should branch on `.code` / `.retryable`.
 */
export class ShamirDbError extends Error {
  /** Server error code (e.g. `"timeout"`, `"validation"`, `"tx_conflict"`). */
  readonly code: string;
  /** Human-readable detail returned by the server (without the code prefix). */
  readonly detail: string;
  /** Whether retrying the same request may succeed (see {@link isRetryableCode}). */
  readonly retryable: boolean;
  /** Required client recovery action, if this code has one (see {@link faultCodeClientAction}). */
  readonly clientAction: FaultClientAction | undefined;
  /** Repo slot named by an outer dictionary fence, when the reply marks one. */
  declare readonly repo?: number | bigint;
  /** Per-field refusals of a refused write; empty for any other error. */
  readonly faults: readonly FieldFault[];
  /**
   * Of a refused request: `true` where a write of it may be stored, and then
   * `retryable` is `false`; `false` where none is.
   */
  declare readonly unknownOutcome?: boolean;
  /** What the refused request left on the server; only a named reply tells it (`fromNamedReply`). */
  declare readonly outcome?: RequestOutcome;
  /** The members of that reply: `details` and `fault` with names, `request_id`. */
  declare readonly reply?: Readonly<Record<string, unknown>>;
  /** What became of the transaction, when one was not committed. */
  declare readonly transaction?: UncommittedTransaction;

  constructor(code: string, detail: string, faults: readonly FieldFault[] = []) {
    super(`db error [${code}]: ${detail}`);
    this.name = 'ShamirDbError';
    this.code = code;
    this.detail = detail;
    this.retryable = isRetryableCode(code);
    this.clientAction = faultCodeClientAction(code);
    this.faults = faults;
    // Restore prototype chain (TS target < ES2015 interop safety).
    Object.setPrototypeOf(this, ShamirDbError.prototype);
  }
}

/** Why the server ended a live subscription. */
export type SubscriptionEndReason =
  | { readonly kind: 'closed'; readonly seq: SubId }
  | { readonly kind: 'slow_consumer'; readonly seq: SubId };

/** The server ended a live subscription; queued events drain before this is reported. */
export class SubscriptionEndedError extends Error {
  readonly code = 'subscription_ended';
  readonly retryable = false;
  readonly unknownOutcome = false;
  constructor(readonly reason: SubscriptionEndReason) {
    super(reason.kind === 'slow_consumer'
      ? 'server ended the subscription after slow-consumer backpressure'
      : 'server closed the subscription');
    this.name = 'SubscriptionEndedError';
    Object.setPrototypeOf(this, SubscriptionEndedError.prototype);
  }
}

/** The client could not retain every subscription event without losing data. */
export class SubscriptionOverflowError extends Error {
  readonly code = 'subscription_overflow';
  readonly retryable = false;
  readonly unknownOutcome = false;
  constructor(readonly maxQueuedEvents: number) {
    super(`subscription queue limit ${maxQueuedEvents} exceeded; reconcile the subscription before resubscribing`);
    this.name = 'SubscriptionOverflowError';
    Object.setPrototypeOf(this, SubscriptionOverflowError.prototype);
  }
}

/**
 * Raised when a pending request or a connection attempt exceeds its client-side
 * deadline (Finding 2.2). The server bounds only `Execute` via
 * `max_execution_time_secs` — `Ping`, `TxCommit`, `CreateScramUser`, or a lost
 * response id would otherwise hang the caller forever. Carries a stable
 * `code: 'client_timeout'`. A read is `retryable`; a sent write is not: its
 * reply was lost, so `unknownOutcome` is `true`.
 */
export class ShamirTimeoutError extends Error {
  readonly code = 'client_timeout';
  readonly retryable: boolean;
  /** The request may have been applied: reconcile before repeating it. */
  readonly unknownOutcome: boolean;
  /**
   * `"request"` (no response within `requestTimeoutMs`), `"connect"` or
   * `"handshake"` (`handshakeTimeoutMs`).
   */
  readonly phase: 'request' | 'connect' | 'handshake';

  constructor(
    phase: 'request' | 'connect' | 'handshake',
    timeoutMs: number,
    unknownOutcome = false,
    hint?: string,
  ) {
    super(
      phase === 'connect'
        ? `connection attempt timed out after ${timeoutMs}ms${hint === undefined ? '' : `: ${hint}`}`
        : phase === 'handshake'
          ? `handshake timed out after ${timeoutMs}ms`
          : `request timed out after ${timeoutMs}ms (no server response)`,
    );
    this.name = 'ShamirTimeoutError';
    this.phase = phase;
    this.unknownOutcome = unknownOutcome;
    this.retryable = !unknownOutcome;
    Object.setPrototypeOf(this, ShamirTimeoutError.prototype);
  }
}

/** `transport: 'webtransport'` in a runtime without `WebTransport`. */
export class WebTransportUnavailableError extends Error {
  readonly code = 'webtransport_unavailable';
  readonly retryable = false;
  constructor() {
    super("transport 'webtransport' needs WebTransport, and this runtime has none: "
      + 'in Node use the Node package (shamir-client) and its `quic` connection, '
      + 'or pass an implementation in `webTransport.implementation`');
    this.name = 'WebTransportUnavailableError';
    Object.setPrototypeOf(this, WebTransportUnavailableError.prototype);
  }
}

/** The connection ended before the reply arrived (`cause` is the transport error). */
export class ConnectionLostError extends Error {
  readonly code = 'connection_closed';
  readonly retryable = false;
  readonly unknownOutcome: boolean;
  override readonly cause: unknown;

  constructor(cause: unknown, unknownOutcome: boolean) {
    super(cause instanceof Error ? cause.message : String(cause));
    this.name = 'ConnectionLostError';
    this.cause = cause;
    this.unknownOutcome = unknownOutcome;
    Object.setPrototypeOf(this, ConnectionLostError.prototype);
  }
}

/** Envelope errors sent before the request runs; after any other it may have run. */
const NOT_DISPATCHED_ENVELOPE_CODES: ReadonlySet<string> = new Set([
  'session_expired', 'session_invalidated', 'rate_limited',
]);

/**
 * A server's error word as it may reach a log or a terminal: cut to a code's
 * length and alphabet.
 */
export function printableServerCode(raw: string): string {
  return raw.slice(0, 64).replace(/[^A-Za-z0-9_.-]/g, '?');
}

/**
 * The server answered with a session-envelope error instead of a reply.
 * `code` is its word: `session_expired`, `session_invalidated` (log in or
 * reconnect again), `rate_limited` (refused before execution, retryable) or
 * anything else, e.g. `application_error` (a write's outcome is unknown).
 */
export class ShamirServerError extends Error {
  readonly code: string;
  readonly retryable: boolean;
  readonly unknownOutcome: boolean;

  constructor(raw: string, sentWrite = false) {
    const code = printableServerCode(raw);
    super(`protocol error: ${code}`);
    this.name = 'ShamirServerError';
    this.code = code;
    this.retryable = code === 'rate_limited';
    this.unknownOutcome = sentWrite && !NOT_DISPATCHED_ENVELOPE_CODES.has(code);
    Object.setPrototypeOf(this, ShamirServerError.prototype);
  }
}

/**
 * The caller's `AbortSignal` fired. The client stops waiting; a request that
 * was already sent still runs on the server (`unknownOutcome` for a write).
 * `name` is `AbortError`, as for `fetch`.
 */
export class ShamirAbortError extends Error {
  readonly code = 'aborted';
  readonly retryable = false;
  readonly unknownOutcome: boolean;
  readonly reason: unknown;

  constructor(reason: unknown, unknownOutcome: boolean) {
    super('the call was aborted by its AbortSignal');
    this.name = 'AbortError';
    this.reason = reason;
    this.unknownOutcome = unknownOutcome;
    Object.setPrototypeOf(this, ShamirAbortError.prototype);
  }
}

/**
 * Codes that leave a write in doubt although it is one transaction: the server
 * itself cannot tell, or the reply could not be read. Not here are `timeout` and
 * `schema_migration_in_doubt`: both come before a commit. What they prove of a
 * request that is no transaction is told by the request (`refusedRequest`).
 */
export const UNKNOWN_OUTCOME_CODES: ReadonlySet<string> = new Set([
  'wal_outcome_unknown',
  'wal_durability',
  'wal_requires_reopen',
  'internal',
  'schema_migration_postcondition_failed',
  'protocol_violation',
  'decode',
]);

/**
 * `true` when a write sent with the failed call may have been applied. Such a
 * write must not be repeated before it is reconciled. A refusal is judged by the
 * request it answers; only an error without one is judged by its code.
 */
export function isOutcomeUnknown(error: unknown): boolean {
  if (error === null || typeof error !== 'object') return false;
  const shaped = error as { unknownOutcome?: unknown; transaction?: { status?: unknown } };
  if (typeof shaped.unknownOutcome === 'boolean') return shaped.unknownOutcome;
  if (shaped.transaction !== undefined) return shaped.transaction.status === 'indeterminate';
  return error instanceof ShamirDbError
    && (UNKNOWN_OUTCOME_CODES.has(error.code) || error.code.startsWith('unknown_fault('));
}

/**
 * The server closed a login where a reply was due: it refuses and throttles
 * logins without a body.
 */
export class LoginRefusedError extends Error {
  readonly code = 'login_refused';
  /** `true` before the challenge: nothing derived from the password was sent. */
  readonly retryable: boolean;
  constructor(stage = 'before the challenge') {
    super(`login refused ${stage}: the server closed the connection. It throttles logins `
      + 'by rate, locks out repeated failures and limits the sessions of an account');
    this.name = 'LoginRefusedError';
    this.retryable = stage === 'before the challenge';
    Object.setPrototypeOf(this, LoginRefusedError.prototype);
  }
}

/** The former name of {@link LoginRefusedError}. */
export const HandshakeVersionMismatchError = LoginRefusedError;
export type HandshakeVersionMismatchError = LoginRefusedError;

export class ChallengeLayoutError extends Error {
  readonly code = 'challenge_layout';
  constructor(detail: string) {
    super(`invalid challenge layout: ${detail}`);
    this.name = 'ChallengeLayoutError';
    Object.setPrototypeOf(this, ChallengeLayoutError.prototype);
  }
}

/** A signed rotation of the server identity key, verified against the pin. */
export interface PendingRotation {
  previousPin: Uint8Array;
  newPin: Uint8Array;
  /** End of the overlap window, unix nanoseconds. */
  transitionUntilNs: bigint;
}

/**
 * The server's Ed25519 identity did not match what the client pinned, or the
 * server's `identity_sig` did not verify. Mirrors the Rust reference's
 * `ServerIdentityChanged` / `ServerSignatureInvalid` outcomes of
 * `process_auth_ok` (crates/net/shamir-connect/src/client/handshake.rs). The
 * session is torn down before any application data flows; `reason`
 * distinguishes the two failure modes. Not retryable against the same pin:
 * either the deployment's identity key genuinely rotated (update
 * `trustedPin`) or the connection is intercepted.
 */
export class ServerIdentityChangedError extends Error {
  readonly code = 'server_identity_changed';
  readonly retryable = false;
  readonly reason: 'pin_mismatch' | 'identity_sig_invalid';
  /** `SHA256(server_pub_key)` the server presented, when login refused it. */
  readonly presentedPin: Uint8Array | undefined;
  /**
   * The server's signed key rotation from the pinned key, when there is one.
   * It is never accepted silently: confirm it, then log in with `newPin`.
   */
  readonly rotation: PendingRotation | undefined;

  constructor(
    reason: 'pin_mismatch' | 'identity_sig_invalid',
    detail?: string,
    presentedPin?: Uint8Array,
    rotation?: PendingRotation,
  ) {
    super(`server identity changed (${reason})${detail === undefined ? '' : `: ${detail}`}`);
    this.name = 'ServerIdentityChangedError';
    this.reason = reason;
    this.presentedPin = presentedPin;
    this.rotation = rotation;
    Object.setPrototypeOf(this, ServerIdentityChangedError.prototype);
  }
}


/**
 * Password login met a server with no `trustedPin` and without
 * `acceptNewHost`: it stops before any password-derived byte is sent. Show
 * `presentedPin` (`SHA256(server_pub_key)`) to the user, then retry with it as
 * `trustedPin`.
 */
export class UnknownServerError extends Error {
  readonly code = 'unknown_server';
  readonly retryable = false;
  readonly presentedPin: Uint8Array;

  constructor(presentedPin: Uint8Array) {
    super('unknown server: no trustedPin and acceptNewHost is not set');
    this.name = 'UnknownServerError';
    this.presentedPin = presentedPin;
    Object.setPrototypeOf(this, UnknownServerError.prototype);
  }
}

/**
 * This client changed its password, so the server ended every session of the
 * account, this one included. Log in again with the new password.
 */
export class PasswordChangedError extends Error {
  readonly code = 'password_changed';
  readonly retryable = false;

  constructor() {
    super('password changed: the server ended every session of this account; log in with the new password');
    this.name = 'PasswordChangedError';
    Object.setPrototypeOf(this, PasswordChangedError.prototype);
  }
}

/**
 * This client logged out: the session is over and its secrets are erased.
 * Log in again for a new session.
 */
export class LoggedOutError extends Error {
  readonly code = 'logged_out';
  readonly retryable = false;

  constructor() {
    super('logged out: this session has ended; log in again');
    this.name = 'LoggedOutError';
    Object.setPrototypeOf(this, LoggedOutError.prototype);
  }
}

/**
 * Session-layer authentication failure (key login / reconnect / request
 * proofs). Carries a stable string `code`; `detail` must never contain
 * handle bytes, holder keys, nonces, or seeds.
 */
export class SessionAuthError extends Error {
  readonly code: string;

  constructor(code: string, detail?: string) {
    super(detail === undefined ? `session auth failed: ${code}` : `session auth failed (${code}): ${detail}`);
    this.name = 'SessionAuthError';
    this.code = code;
    Object.setPrototypeOf(this, SessionAuthError.prototype);
  }
}

/**
 * The session is unrecoverable on this connection and the primary login
 * (full key login / SCRAM) must be run again before resuming.
 */
export class ReconnectRequiredError extends Error {
  readonly code = 'reconnect_required';
  readonly requiresPrimaryLogin = true;

  constructor(detail: string) {
    super(`primary login required: ${detail}`);
    this.name = 'ReconnectRequiredError';
    Object.setPrototypeOf(this, ReconnectRequiredError.prototype);
  }
}

/**
 * The session grant (or the `rest_session_opened` reply) announces no query
 * version range, or none both sides support. Raised BEFORE the first request,
 * so nothing was sent and nothing can have run. `clientMin`/`clientMax` name
 * this client's range, `serverMin`/`serverMax` the peer's (`null` = legacy
 * scalar or fully absent announcement). Not retryable against the same peer.
 */
export class QueryVersionIncompatibleError extends Error {
  readonly code = 'query_version_incompatible';
  readonly retryable = false;
  readonly clientMin: number;
  readonly clientMax: number;
  readonly serverMin: number | null;
  readonly serverMax: number | null;

  constructor(clientMin: number, clientMax: number, serverMin: number | null, serverMax: number | null) {
    super(
      `query version negotiation failed: client supports [${clientMin}, ${clientMax}], `
        + `server announces [${serverMin === null ? 'none' : serverMin}, ${serverMax === null ? 'none' : serverMax}]`,
    );
    this.name = 'QueryVersionIncompatibleError';
    this.clientMin = clientMin;
    this.clientMax = clientMax;
    this.serverMin = serverMin;
    this.serverMax = serverMax;
    Object.setPrototypeOf(this, QueryVersionIncompatibleError.prototype);
  }
}

/**
 * Invalid REST client/transport configuration (authority, audience, nonce,
 * fetch availability). Mirrors `RestConfigError` from the HTTP transport
 * (`crates/net/shamir-transport-http`). Not retryable.
 */
export class RestConfigError extends Error {
  readonly code = 'invalid_rest_config';
  readonly retryable = false;

  constructor(detail: string) {
    super(`invalid REST config: ${detail}`);
    this.name = 'RestConfigError';
    Object.setPrototypeOf(this, RestConfigError.prototype);
  }
}

/**
 * The caller supplied a REST request nonce this client instance has already
 * used. REST nonces are strictly one-use (TRANSPORT_HTTP.md §10); the nonce
 * bytes are never included in the message.
 */
export class RestNonceReuseError extends Error {
  readonly code = 'rest_nonce_reused';
  readonly retryable = false;

  constructor() {
    super('REST request nonce was already used by this client');
    this.name = 'RestNonceReuseError';
    Object.setPrototypeOf(this, RestNonceReuseError.prototype);
  }
}

/** The statuses the REST listener answers with before it dispatches anything. */
const REFUSED_STATUSES: ReadonlySet<number> = new Set([
  400, 401, 403, 404, 405, 411, 413, 415, 431,
]);

/**
 * Refusals that pass by themselves. A proxy can give them after it forwarded
 * the request, so by the status alone a write is not known to be refused.
 */
export const TRANSIENT_STATUSES: ReadonlySet<number> = new Set([408, 429, 503]);

/**
 * The REST endpoint answered with a non-200 status (or a network failure on
 * `ping`, status `0` / code `network_error`). `retryable` is `true` only for
 * `408`/`429`/`503` with a known outcome; the client itself never retries.
 */
export class RestHttpError extends Error {
  readonly status: number;
  readonly code: string;
  /**
   * The request may have been applied: a `500` does not prove it was not, nor
   * do `408`/`429`/`503` from anything but the pinned server. `false` for a
   * refusal before dispatch and for a request that changes nothing.
   */
  unknownOutcome: boolean;

  constructor(status: number, code: string) {
    super(`REST request failed (${status} ${code})`);
    this.name = 'RestHttpError';
    this.status = status;
    this.code = code;
    this.unknownOutcome = status !== 0 && !REFUSED_STATUSES.has(status);
    Object.setPrototypeOf(this, RestHttpError.prototype);
  }

  get retryable(): boolean {
    return TRANSIENT_STATUSES.has(this.status) && !this.unknownOutcome;
  }
}

/** Nothing of the request was sent: the REST connection could not be made. */
export class RestNotSentError extends Error {
  readonly code = 'rest_not_sent';
  readonly retryable = true;

  constructor(detail: string) {
    super(`REST connection failed, nothing was sent: ${detail}`);
    this.name = 'RestNotSentError';
    Object.setPrototypeOf(this, RestNotSentError.prototype);
  }
}

/**
 * The request was sent but the outcome could not be observed (fetch rejected
 * after write, or the response body could not be read). The write may have
 * been applied; the caller must NOT retry under any nonce. Body, nonce and
 * handle bytes are never included in the message.
 */
export class RestUnknownOutcomeError extends Error {
  readonly code = 'rest_unknown_outcome';
  /** `false` where the request changes nothing. */
  unknownOutcome = true;
  readonly retryable = false;

  constructor(detail = 'response lost after request was sent; outcome is unknown') {
    super(`REST outcome unknown: ${detail}`);
    this.name = 'RestUnknownOutcomeError';
    Object.setPrototypeOf(this, RestUnknownOutcomeError.prototype);
  }
}
