/** The types of the named form: what goes in and what comes out. */

import type { TxOpened } from '../../client/api/internals.js';
import type {
  KickSessionsOp,
  LogoutOp,
  SetReplicatorOp,
  SetSuperuserOp,
} from '../../types/access/admin.js';
import type { ReadAuditReply, ReadLogReply, ServerMetricsReply } from '../../types/access/observe.js';
import type {
  CancelOutcome,
  GetRecordRequest,
  OperatorStatus,
  OperatorStatusRequest,
  ShapeStatsPage,
} from '../../types/access/operator.js';
import type {
  CancelCursorRequest,
  CreateCursorRequest,
  CursorClosedResponse,
  CursorPageResponse,
  FetchNextRequest,
} from '../../types/read/cursor.js';
import type { ReplRequest, ReplResponse } from '../../types/stream/replication.js';
import type {
  BatchOpInput,
  BatchRequest,
  BatchResponse,
  DdlOpStatus,
  IsolationLevel,
  TransactionInfo,
} from '../../types/write/batch.js';
import type { WireValue } from '../../types/write/write.js';
import type { VisibilityState, VisibilityWait } from '../../visibility/types.js';
import type { ActivityPage } from '../admin/activity/model.js';
import type {
  ActiveKeysChoice,
  AuthKeyAdded,
  AuthKeyAdminOp,
  AuthKeyEnrollmentChallenge,
  AuthKeyRevoked,
  AuthKeysListed,
} from '../admin/auth-key/model.js';

type U64 = number | bigint;

// ── Requests ────────────────────────────────────────────────────────

/** A value of the named form: plain JSON. */
export type NamedValue =
  | null
  | boolean
  | number
  | string
  | NamedValue[]
  | { [member: string]: NamedValue };

/** One request in the named form: `arguments` of the tool `request` of a mcp-jack client. */
export interface NamedRequest {
  readonly op: string;
  readonly [member: string]: NamedValue;
}

/** A `Batch`, a `Query`, an `UpdateBuilder`. */
export interface BodyBuilder {
  build(): BatchRequest | BatchOpInput;
}

/** What runs as a batch: a whole one, or a single operation, whose result has the alias `_`. */
export type BatchBody = BodyBuilder | BatchRequest | BatchOpInput;

export interface PingRequest {
  op: 'ping';
}

export interface ExecuteRequest {
  op: 'execute';
  query_version?: number;
  db: string;
  batch: BatchRequest;
}

export interface TxBeginRequest {
  op: 'tx_begin';
  query_version?: number;
  db: string;
  repo: string;
  isolation?: IsolationLevel;
}

export interface TxExecuteRequest {
  op: 'tx_execute';
  query_version?: number;
  db: string;
  tx_handle: U64;
  batch: BatchRequest;
}

export interface TxCommitRequest {
  op: 'tx_commit';
  query_version?: number;
  db: string;
  tx_handle: U64;
  visibility_wait?: VisibilityWait;
}

export interface TxRollbackRequest {
  op: 'tx_rollback';
  db: string;
  tx_handle: U64;
}

export interface WaitForVisibilityRequest {
  op: 'wait_for_visibility';
  query_version?: number;
  db: string;
  repo: string;
  version: U64;
  visibility_wait: VisibilityWait;
}

export interface GetDdlOpStatusRequest {
  op: 'get_ddl_op_status';
  db: string;
  repo: string;
  table: string;
  op_id: string;
}

export interface CreateScramUserRequest {
  op: 'create_scram_user';
  name: string;
  password: string;
  roles?: string[];
  hmac?: string;
}

/** Requests of a client with a connection; mcp-jack does not carry them. */
export type ConnectionRequest =
  | ({ op: 'repl' } & ReplRequest)
  | { op: 'change_password_challenge'; client_nonce_cp: Uint8Array }
  | {
      op: 'change_password_verify';
      client_proof_old: Uint8Array;
      new_salt: Uint8Array;
      new_stored_key: Uint8Array;
      new_server_key: Uint8Array;
      active_keys: ActiveKeysChoice;
    }
  | { op: 'open_rest_session'; authority: string }
  | { op: 'issue_rest_nonces'; count: number };

/** Every request of the protocol, as its builder gives it. */
export type RootRequest =
  | PingRequest
  | ExecuteRequest
  | TxBeginRequest
  | TxExecuteRequest
  | TxCommitRequest
  | TxRollbackRequest
  | WaitForVisibilityRequest
  | GetDdlOpStatusRequest
  | CreateScramUserRequest
  | CreateCursorRequest
  | FetchNextRequest
  | CancelCursorRequest
  | GetRecordRequest
  | OperatorStatusRequest
  | SetSuperuserOp
  | SetReplicatorOp
  | LogoutOp
  | KickSessionsOp
  | AuthKeyAdminOp
  | ConnectionRequest;

export interface NamedRequestOptions {
  /**
   * Confirms every operation of the request that the server runs only when it
   * is confirmed (`drop_*`, `chmod`, `grant_role`, ...): their `hmac` becomes
   * the word `confirm`, which mcp-jack takes. Without it the server refuses
   * them with `hmac_required`.
   */
  confirm?: boolean;
}

/** `db` is the database a batch runs on; every other request names its own. */
export interface NamedBatchOptions extends NamedRequestOptions {
  db: string;
}

// ── Replies ─────────────────────────────────────────────────────────

/**
 * What `fromNamedReply` gives, told apart by `kind`, with the values the
 * client itself gives. A refusal is thrown instead.
 */
export type NamedReply =
  | { kind: 'pong' | 'shape_stats_reset' | 'change_password_ok' }
  | { kind: 'batch' | 'tx_batch'; response: BatchResponse }
  | CursorPageResponse
  | CursorClosedResponse
  | ({ kind: 'tx_opened' } & TxOpened)
  // Always a committed one: any other is a refusal.
  | { kind: 'tx_committed'; transaction: TransactionInfo }
  | { kind: 'tx_rolled_back'; tx_handle: U64 }
  | { kind: 'visibility_observed'; version: bigint; visibility: VisibilityState }
  | { kind: 'record'; record: Record<string, WireValue> }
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
  | { kind: 'sessions_ended'; count: number; user: string | null }
  | ({ kind: 'auth_keys_listed' } & AuthKeysListed)
  | ({ kind: 'auth_key_enrollment_challenge' } & AuthKeyEnrollmentChallenge)
  | ({ kind: 'auth_key_added' } & AuthKeyAdded)
  | ({ kind: 'auth_key_revoked' } & AuthKeyRevoked)
  | ({ kind: 'repl' } & ReplResponse)
  | {
      kind: 'change_password_challenge';
      server_nonce_cp: Uint8Array;
      salt: Uint8Array;
      kdf_memory_kb: number;
      kdf_time: number;
      kdf_parallelism: number;
      kdf_argon2_version: number;
    }
  | {
      kind: 'rest_session_opened';
      handle: Uint8Array;
      generation: U64;
      generation_nonce: Uint8Array;
      certificate_sha256: Uint8Array;
      expires_at_ns: U64;
      query_version_min: number | null;
      query_version_max: number | null;
    }
  | { kind: 'rest_nonces_issued'; nonces: Uint8Array; ttl_ms: number };
