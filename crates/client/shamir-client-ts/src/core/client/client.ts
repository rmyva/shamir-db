/**
 * ShamirClient — platform-agnostic core.
 *
 * Constructed with a `Platform`; all platform specifics (crypto, sockets)
 * are delegated there. No `node:crypto`, `ws`, or WebCrypto imports here.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { VisibilityWait, VisibilityState } from '../visibility/types.js';
import { validateTransactionVisibility, normalizeWait } from '../visibility/positions.js';
import { commitTransaction } from '../visibility/commit.js';
import { waitForVisibility } from '../visibility/wait.js';
import { executeWithReceipts, requestChangesSince, type AliasReceipt, type ChangesSinceResult } from '../receipts/index.js';
import { decodeActivityPage } from '../builders/admin/activity/decode.js';
import type { ActivityPage, ListActivityRequest } from '../builders/admin/activity/model.js';
import {
  activityRequest,
  cancelCursorAdmin,
  cancelRequest,
  cancelTx,
  listShapeStats,
  readAudit,
  readLog,
  resetShapeStats,
  serverMetrics,
} from '../builders/admin/activity/wire.js';
import {
  backupStatus,
  cancelBackup,
  cancelExport,
  exportStatus,
  startBackup,
  startExport,
} from '../builders/ddl/ddl-misc.js';
import type { Platform } from '../support/platform.js';
import type { ConnectOptions as ScramConnectOptions, ConnectLocalOptions } from '../types/connection.js';
import type { BatchResponse, TransactionInfo, IsolationLevel, DdlOpStatus } from '../types/write/batch.js';
import type { WireValue } from '../types/write/write.js';
import type { ReadQuery } from '../types/read/query.js';
import type { CreateCursorRequest, FetchNextRequest, CancelCursorRequest } from '../types/read/cursor.js';
import type {
  ReadAuditReply,
  ReadAuditRequest,
  ReadLogReply,
  ReadLogRequest,
  ServerMetricsReply,
  ServerMetricsRequest,
} from '../types/access/observe.js';
import type { JournalHold, ReplRequest, ReplResponse } from '../types/stream/replication.js';
import type {
  BackupStatusReceipt,
  CancelBackupReceipt,
  CancelOutcome,
  ExportCancelReceipt,
  ExportScope,
  ExportStartReceipt,
  ExportStatusReceipt,
  OperatorStatus,
  ShapeStatsPage,
  ShapeStatsRequest,
  StartBackupReceipt,
} from '../types/access/operator.js';
import {
  PasswordChangedError,
  LoggedOutError,
  ConnectionLostError,
  ShamirTimeoutError,
} from '../support/errors.js';
import { CursorIterator } from './cursor-iterator.js';
import type { QueryBuildable } from './cursor-iterator.js';
import type { RotationInProgress } from '../protocol/protocol.js';
import { signCanonical } from '../protocol/hmac.js';
import {
  openScramSession,
  openLocalSession,
  openKeyLoginConnect,
  openReconnectConnect,
  openReconnectLocal,
  type SessionOpened,
  type ChannelBinding,
  type KeyLoginConnectOptions,
  type KeyLoginLocalOptions,
  type ReconnectOptions,
  type ReconnectLocalOptions,
  type ReconnectState,
} from '../protocol/session/index.js';
import type { SessionHandle } from '../../session-wire/proof.js';
import type { HolderSigner } from '../../session-wire/credential.js';
import type { ServerSessionFrame } from '../../session-wire/session.js';
import { Db } from './db.js';
import { SubscriptionRouter } from './subscription-router.js';
import type { DictionaryCache } from '../support/dictionary/dictionary-cache.js';
import { RestSession, type RestSessionOptions } from '../protocol/rest/session.js';
import { RequestChannel, type CallOptions } from './api/channel.js';
import { signBatchOp } from './api/signing.js';
import * as operator from './api/operator.js';
import {
  getDdlOpStatus,
  createScramUser,
  setSuperuser,
  setReplicator,
  changePassword,
  resolvePrincipal,
  logoutSession,
  kickSessions,
  type LogoutOptions,
  type TxOpened,
  type ScramUserCreated,
  type SuperuserSet,
  type ReplicatorSet,
} from './api/internals.js';
import { assertAuthKeyChannelAllowed } from '../builders/admin/auth-key/channel.js';
import { buildAuthKeyEnrollmentTranscript } from '../builders/admin/auth-key/wire.js';
import {
  sendAddAuthKey,
  sendBeginAuthKeyEnrollment,
  sendListAuthKeys,
  sendRevokeAuthKey,
} from '../builders/admin/auth-key/client.js';
import type {
  AuthKeyAddOptions,
  AuthKeyAdded,
  AuthKeyEnrollmentChallenge,
  AuthKeyEnrollmentOptions,
  AuthKeyListOptions,
  AuthKeyRevoked,
  AuthKeyRevokeOptions,
  AuthKeysListed,
  ActiveKeysChoice,
} from '../builders/admin/auth-key/model.js';

export type { TxOpened, ScramUserCreated, SuperuserSet, ReplicatorSet, LogoutOptions } from './api/internals.js';
export type { CallOptions } from './api/channel.js';

/** Quiet time before a ping; twice this is within the server's idle limits. */
const DEFAULT_KEEPALIVE_MS = 180_000;
/** How long a quiet keepalive ping may wait before the channel is considered lost. */
const DEFAULT_KEEPALIVE_PING_TIMEOUT_MS = 30_000;
/** How long `close` waits for the server to end the session. */
const CLOSE_LOGOUT_MS = 5_000;

/** The auth-key builders refuse unknown options: `signal` belongs to the call. */
function withoutSignal<T extends CallOptions>(options: T | undefined): T | undefined {
  if (typeof options !== 'object' || options === null || !('signal' in options)) return options;
  const { signal: _signal, ...own } = options;
  return own as T;
}

export class ShamirClient {
  private readonly platform: Platform;
  /** Frames out, replies in; see {@link RequestChannel}. */
  private readonly channel: RequestChannel;
  /**
   * Internal identity (activation / family identity, `auth_ok.session_id`):
   * keys the admin HMAC and `changePassword`. DISTINCT from the opaque
   * session handle (a bearer secret kept only in memory).
   */
  private readonly _internalIdentity: Uint8Array;
  /** Opaque session handle (bearer secret; in-memory only, redacted). */
  private readonly _handle: SessionHandle;
  private readonly _generation: bigint;
  private readonly _generationNonce: Uint8Array;
  private readonly _connectionNonce: Uint8Array;
  /** In-memory holder signer; never persisted/logged. */
  private readonly _holder: HolderSigner;
  private readonly _serverPubKey: Uint8Array;
  private readonly _expiresAtNs: bigint;
  private readonly subscriptionRouter = new SubscriptionRouter();
  /** Per-`(db, repo)` dictionaries delivered at authorization (FK1-D §4). */
  private readonly _dictionaries: DictionaryCache;
  /**
   * Query-language major negotiated at the connection (highest common major
   * with the grant's announced range). Set once at connect/reconnect; every
   * `query_version`-carrying request carries it.
   */
  private readonly _serverQueryVersion: number;
  /**
   * NFC-normalized username from the primary login, needed by
   * `changePassword` to build `auth_message_cp`. Reconnect keeps the stored
   * in-memory username; `undefined` when the session came from
   * `ReconnectOptions` without `normalizedUser`.
   */
  private readonly _normalizedUser: string | undefined;
  /** Channel binding this session was opened with (S1); may be `undefined`. */
  private readonly _channelBinding: ChannelBinding | undefined;
  /** Pin of the server identity this session is bound to: SHA256(serverPubKey). */
  private readonly _trustedPin: Uint8Array;
  private readonly _rotationInProgress: RotationInProgress | undefined;
  private readonly _kdfUpgradeRequired: boolean;
  /** Whether `close` ends the session: not once what a reconnect needs was taken. */
  private _endsOnClose = true;
  private _keepalive: ReturnType<typeof setTimeout> | undefined;
  /** The quiet period in force (`null`/`0` = off); an unchanged value is a no-op. */
  private _keepaliveQuietMs: number | null = null;
  private _keepaliveGeneration = 0;

  /**
   * Optional hook called for decoded response/error frames that carry
   * neither a known `rid` nor a fatal (rid-less) error. By default such
   * frames are silently dropped.
   */
  onUnroutedFrame?: (frame: ServerSessionFrame) => void;

  private constructor(platform: Platform, opened: SessionOpened, requestTimeoutMs?: number) {
    this.platform = platform;
    this._internalIdentity = opened.internalIdentity;
    this._handle = opened.handle;
    this._generation = opened.generation;
    this._generationNonce = opened.generationNonce;
    this._connectionNonce = opened.connectionNonce;
    this._holder = opened.holder;
    this._serverPubKey = opened.serverPubKey;
    this._expiresAtNs = opened.expiresAtNs;
    this._serverQueryVersion = opened.serverQueryVersion;
    this._normalizedUser = opened.normalizedUser;
    this._channelBinding = opened.binding;
    this._trustedPin = opened.trustedPin;
    this._rotationInProgress = opened.rotationInProgress;
    this._kdfUpgradeRequired = opened.kdfUpgradeRequired ?? false;
    this._dictionaries = opened.dictionaries;
    this.channel = new RequestChannel(
      platform,
      opened.framer,
      {
        handleDigest: opened.handle.digest(platform),
        generation: opened.generation,
        generationNonce: opened.generationNonce,
        connectionNonce: opened.connectionNonce,
        holder: opened.holder,
        queryVersion: this._serverQueryVersion,
      },
      this.subscriptionRouter,
      opened.dictionaries,
      requestTimeoutMs,
      // The dictionary control ops ride this session's execute (FK1-D §2).
      (db, batch) => this.execute(db, batch),
      (frame) => this.onUnroutedFrame?.(frame),
    );
    this.setKeepalive(DEFAULT_KEEPALIVE_MS);
  }

  /** Open a WS connection, run SCRAM, and return an authenticated client. */
  static async connect(platform: Platform, opts: ScramConnectOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openScramSession(platform, opts), opts.requestTimeoutMs);
  }

  /** Local IPC (Unix socket / Named Pipe, TRANSPORT_UNIX.md); Node-only, see `openLocalSession`. */
  static async connectLocal(platform: Platform, opts: ConnectLocalOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openLocalSession(platform, opts), opts.requestTimeoutMs);
  }

  /** Primary login with an Ed25519 credential key (hello → challenge → proofs → grant). */
  static async connectWithKey(platform: Platform, opts: KeyLoginConnectOptions | KeyLoginLocalOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openKeyLoginConnect(platform, opts), opts.requestTimeoutMs);
  }

  /**
   * Reconnect with the in-memory {@link reconnectState} (fresh
   * challenge/proof exchange; no tickets). Throws `ReconnectRequiredError`
   * (primary login required) when rejected — never a silent fallback.
   */
  static async reconnect(platform: Platform, opts: ReconnectOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openReconnectConnect(platform, opts), opts.requestTimeoutMs);
  }

  /** Reconnect over local IPC (Unix socket / Named Pipe); Node-only. */
  static async reconnectLocal(platform: Platform, opts: ReconnectLocalOptions): Promise<ShamirClient> {
    return ShamirClient.fromOpened(platform, await openReconnectLocal(platform, opts), opts.requestTimeoutMs);
  }

  private static fromOpened(platform: Platform, o: SessionOpened, requestTimeoutMs: number | undefined): ShamirClient {
    return new ShamirClient(platform, o, requestTimeoutMs);
  }

  /**
   * Internal identity (32 bytes) used for admin HMAC keying and
   * `changePassword` — DISTINCT from the opaque session handle, which is
   * never exposed as bytes.
   */
  sessionId(): Uint8Array {
    return this._internalIdentity;
  }

  /** Same as {@link trustedPin}, under the name the Rust SDK and the Node package use. */
  serverPubKeyPin(): Uint8Array {
    return this._trustedPin;
  }

  /**
   * `SHA256(server_pub_key)` (32 bytes) — the pin of the server identity this
   * session is bound to. Verified against `ConnectOptions.trustedPin` when one
   * was supplied; with `acceptNewHost` this is the captured pin. Persist it
   * and pass it back as `trustedPin` on later connections.
   */
  trustedPin(): Uint8Array {
    return this._trustedPin;
  }

  /**
   * `auth_ok.rotation_in_progress` of a password login: the server is in an
   * identity key rotation overlap. A hint; no pin is updated.
   */
  rotationInProgress(): RotationInProgress | undefined {
    return this._rotationInProgress;
  }

  /** `auth_ok.kdf_upgrade_required`: change the password to upgrade its KDF. */
  kdfUpgradeRequired(): boolean {
    return this._kdfUpgradeRequired;
  }

  /** Absolute session expiry (unix nanoseconds). */
  expiresAtNs(): bigint {
    return this._expiresAtNs;
  }

  /**
   * Opaque session handle for later `reconnect` calls, the holder signer,
   * and the session generation. ALL are in-memory only — never persist or
   * log them; if the handle or holder is lost (process restart etc.) the
   * caller must do a primary login (`connect` / `connectWithKey`). A lost
   * or rejected reconnect never silently falls back to primary login.
   */
  sessionHandle(): SessionHandle {
    this._endsOnClose = false;
    return this._handle;
  }

  /** In-memory holder signer for `reconnect`; redacted debug output. */
  holderSigner(): HolderSigner {
    this._endsOnClose = false;
    return this._holder;
  }

  /**
   * What `reconnect` / `reconnectLocal` need, spread into their options:
   * handle, holder signer, server pin and identity. Never persist or log it.
   */
  reconnectState(): ReconnectState {
    this._endsOnClose = false;
    return {
      handle: this._handle, holder: this._holder, trustedPin: this._trustedPin,
      internalIdentity: this._internalIdentity, normalizedUser: this._normalizedUser,
      requestTimeoutMs: this.channel.requestTimeoutMs,
    };
  }

  /** Session generation (incremented per reconnect grant). */
  generation(): bigint {
    return this._generation;
  }

  /**
   * @internal Used by the Node binding; not part of the public API.
   *
   * Hex HMAC-SHA256 tag over `canonical`, keyed by the internal identity
   * (`SHA256("shamir-db hmac key v1\0" || internal_identity)`) — NEVER the
   * opaque session handle. The
   * "did-you-mean-it" intent tag the server requires on destructive
   * `drop_*` / migration ops. Pair with the `hmac.canonical*` builders.
   */
  hmacTagHex(canonical: Uint8Array): string {
    return signCanonical(this.platform, this._internalIdentity, canonical);
  }

  /**
   * REST session for `authority` (`host[:port]` of the server's REST listener);
   * ends with this connection and takes its request deadline.
   */
  openRestSession(authority: string, options?: RestSessionOptions): Promise<RestSession> {
    return RestSession.open({
      platform: this.platform,
      holder: this._holder,
      requestTimeoutMs: this.channel.requestTimeoutMs,
      control: (req) => this.channel.send(req),
      carry: (req, transport, queryVersion) => this.channel.carry(req, transport, queryVersion),
    }, authority, options);
  }

  /**
   * A copy of `op` tagged for `db` (the database its batch runs on) with this
   * session's key, as `sign_op` of the Rust SDK: destructive drops, grants,
   * migrations, and `createFunction`/`createValidator`, in a sub-batch or loop
   * body too. An operation the server cannot gate comes back unchanged.
   */
  signOp<T extends object>(db: string, op: T): T {
    return signBatchOp(this, db, op);
  }

  /** The send of one call; calls run concurrently and settle in reply order. */
  private sender(options?: CallOptions): operator.Send {
    return (req) => this.channel.send(req, options);
  }

  /**
   * Health-check ping — zero DB cost. Returns the decoded `DbResponse`
   * (`{ kind: "pong" }`). Uses `DbRequest::Ping`.
   */
  async ping(options?: CallOptions): Promise<object> {
    return this.channel.send({ op: 'ping' }, options);
  }

  /**
   * Execute a BatchRequest against `db`. Returns the unwrapped
   * {@link BatchResponse} (the server's `DbResponse::Batch.response`), so
   * callers read `.results` / `.execution_plan` / `.transaction` directly —
   * matching the napi binding's ergonomics. Throws on transport, protocol,
   * or DB-layer (`kind:"error"`) failures.
   *
   * `BatchRequest.interner_epochs` (member 11) is a retired tombstone: the
   * encoder refuses it, so no epoch attachment happens here.
   */
  async execute(db: string, batch: object, visibilityWait?: VisibilityWait, options?: CallOptions): Promise<BatchResponse> {
    const enrichedBatch: Record<string, unknown> =
      typeof batch === 'object' && batch !== null
        ? { ...(batch as Record<string, unknown>) }
        : { ...(batch as object) };
    if (visibilityWait !== undefined) enrichedBatch.visibility_wait = normalizeWait(visibilityWait);
    const r = await this.channel.send({ op: 'execute', query_version: this._serverQueryVersion, db, batch: enrichedBatch }, options);
    // DbResponse::Batch is `{ kind: "batch", response: BatchResponse }` —
    // unwrap the envelope so callers get the BatchResponse directly.
    if (r.kind === 'batch' && r.response !== undefined) {
      const response = r.response as BatchResponse;
      if (response.transaction != null) validateTransactionVisibility(response.transaction);
      return response;
    }
    throw new Error(
      `unexpected DbResponse kind for execute: ${(r.kind as string) ?? 'missing'}`,
    );
  }

  /**
   * The authorization-delivered dictionary cache (FK1-D §4): per-`(db, repo)`
   * name ↔ id mirrors plus the exact `Inc` per repo, wholesale-replaced at
   * every fresh auth or reconnect grant. Read-only via this accessor.
   */
  get dictionaries(): DictionaryCache {
    return this._dictionaries;
  }

  /**
   * Query-language major negotiated at the connection; the value every
   * `query_version`-carrying request carries.
   */
  serverQueryVersion(): number {
    return this._serverQueryVersion;
  }

  /**
   * @internal The entry of the builders' `.execute()`; used by the Node
   * binding, not part of the public API.
   *
   * {@link ShamirClient.execute}
   * learns dictionaries and names the reply itself, so this is the same call.
   */
  async executeWithTouch(db: string, batch: object, options?: CallOptions): Promise<BatchResponse> {
    return this.execute(db, batch, undefined, options);
  }

  // ── Interactive (multi-call) transactions ─────────────────────────

  /**
   * Open an interactive transaction scoped to a single `repo`. Returns the
   * minted handle + the snapshot version it reads at. `isolation` is
   * `"snapshot"` (default) | `"serializable"`.
   */
  async txBegin(
    db: string,
    repo: string,
    isolation?: IsolationLevel,
    options?: CallOptions,
  ): Promise<TxOpened> {
    const r = await this.channel.send({
      op: 'tx_begin',
      query_version: this._serverQueryVersion,
      db,
      repo,
      ...(isolation !== undefined ? { isolation } : {}),
    }, options);
    if (r.kind !== 'tx_opened') {
      throw new Error(`unexpected DbResponse kind for tx_begin: ${r.kind}`);
    }
    return {
      tx_handle: r.tx_handle as number | bigint,
      snapshot_version: r.snapshot_version as bigint,
      isolation: r.isolation as string,
    };
  }

  /**
   * Run a batch inside an open interactive transaction. State accumulates in
   * the parked transaction (no commit). Returns the {@link BatchResponse}
   * (its `.transaction` stays null — there is no per-call commit outcome yet).
   */
  async txExecute(
    db: string,
    txHandle: number | bigint,
    batch: object,
    options?: CallOptions,
  ): Promise<BatchResponse> {
    const r = await this.channel.send({ op: 'tx_execute', query_version: this._serverQueryVersion, db, tx_handle: txHandle, batch }, options);
    if (r.kind === 'tx_batch' && r.response !== undefined) {
      return r.response as BatchResponse;
    }
    throw new Error(`unexpected DbResponse kind for tx_execute: ${r.kind}`);
  }

  /** Settlement observation; open a fresh snapshot afterwards. */
  waitForVisibility(db: string, repo: string, version: bigint, wait: VisibilityWait, options?: CallOptions): Promise<VisibilityState> {
    return waitForVisibility(this.sender(options), db, repo, version, wait);
  }

  /**
   * One attempt. Resolves only for a committed transaction: an aborted or
   * indeterminate outcome rejects with a `ShamirDbError` carrying `transaction`.
   */
  async txCommit(db: string, txHandle: number | bigint, visibilityWait?: VisibilityWait, options?: CallOptions): Promise<TransactionInfo> {
    return commitTransaction(this.sender(options), db, txHandle, visibilityWait);
  }

  executeWithReceipts(db: string, batch: object, visibilityWait?: VisibilityWait): Promise<{ response: BatchResponse; receipts: AliasReceipt[] }> { return executeWithReceipts(this, db, batch, visibilityWait); }
  changesSince(db: string, repo: string, cursor: number | bigint, limit?: number, incarnations?: boolean): Promise<ChangesSinceResult> { return requestChangesSince(this, db, repo, cursor, limit, incarnations); }

  /** Roll back (abort) an open interactive transaction. */
  async txRollback(db: string, txHandle: number | bigint, options?: CallOptions): Promise<void> {
    const r = await this.channel.send({
      op: 'tx_rollback',
      db,
      tx_handle: txHandle,
    }, options);
    if (r.kind !== 'tx_rolled_back') {
      throw new Error(`unexpected DbResponse kind for tx_rollback: ${r.kind}`);
    }
  }

  async listActivity(db: string, request: ListActivityRequest, options?: CallOptions): Promise<ActivityPage> {
    const response = await this.channel.send(activityRequest(db, request), options, 'activity_page');
    return decodeActivityPage(response.page);
  }

  // ── Operator calls ─────────────────────────────────────────────────
  // Each admin op is the sole operation of a standalone batch on `db`; the
  // server authorizes it (superuser, or `ActivityView` manage).

  /** Cancel an in-flight batch by the request id the activity view shows. */
  cancelRequest(db: string, requestId: number | bigint, options?: CallOptions): Promise<CancelOutcome> {
    return operator.cancelWork(this.sender(options), db, cancelRequest(requestId));
  }

  /** Cancel an open interactive transaction by its activity-view handle. */
  cancelTx(db: string, txHandle: number | bigint, options?: CallOptions): Promise<CancelOutcome> {
    return operator.cancelWork(this.sender(options), db, cancelTx(txHandle));
  }

  /** Cancel another session's result cursor. */
  cancelCursorAdmin(db: string, cursorId: number | bigint, options?: CallOptions): Promise<CancelOutcome> {
    return operator.cancelWork(this.sender(options), db, cancelCursorAdmin(cursorId));
  }

  listShapeStats(db: string, request: ShapeStatsRequest, options?: CallOptions): Promise<ShapeStatsPage> {
    return operator.listShapeStats(this.sender(options), db, listShapeStats(request));
  }

  resetShapeStats(db: string, repo: string, options?: CallOptions): Promise<void> {
    return operator.resetShapeStats(this.sender(options), db, resetShapeStats(repo));
  }

  /**
   * Lines of the server's log, from memory or from the log file (superuser). To
   * follow the log send the `continuation` of each reply with the next request;
   * after `cursor_expired` begin again without it.
   */
  async readLog(db: string, request?: ReadLogRequest, options?: CallOptions): Promise<ReadLogReply> {
    return operator.readLog(this.sender(options), db, readLog(request));
  }

  /**
   * Records of the audit log, newest first (superuser). Only a missing
   * `continuation` ends the walk; after `cursor_expired` begin again without it.
   */
  async readAudit(db: string, request?: ReadAuditRequest, options?: CallOptions): Promise<ReadAuditReply> {
    return operator.readAudit(this.sender(options), db, readAudit(request));
  }

  /** The current metrics of the server as typed samples (superuser). */
  async serverMetrics(db: string, request?: ServerMetricsRequest, options?: CallOptions): Promise<ServerMetricsReply> {
    return operator.serverMetrics(this.sender(options), db, serverMetrics(request));
  }

  /** The journal holds of `repo`, kept for replicas' first loads (superuser). */
  listJournalHolds(db: string, repo: string, options?: CallOptions): Promise<JournalHold[]> {
    return operator.listHolds(this.sender(options), db, repo);
  }

  /** Cancel a journal hold by its listed id (superuser). */
  cancelJournalHold(db: string, repo: string, id: string, options?: CallOptions): Promise<void> {
    return operator.cancelHold(this.sender(options), db, repo, id);
  }

  /** Server version, format stamp, replication and WAL state (superuser). */
  operatorStatus(options?: CallOptions): Promise<OperatorStatus> {
    return operator.operatorStatus(this.sender(options));
  }

  /**
   * Exact-key point read; `key` is a row's `_id` or its 16 bytes. A missing
   * record is a `ShamirDbError` with code `not_found`.
   */
  getRecord(db: string, repo: string, table: string, key: string | Uint8Array, options?: CallOptions): Promise<Record<string, WireValue>> {
    return operator.getRecord(this.sender(options), db, repo, table, key);
  }

  /** Replication pull request (`replHello` / `replPull`); replicator or superuser. */
  repl(request: ReplRequest, options?: CallOptions): Promise<ReplResponse> {
    return operator.repl(this.sender(options), request);
  }

  /** Start an online backup into the destination root `to` on the server. */
  startBackup(db: string, to: string, options?: CallOptions): Promise<StartBackupReceipt> {
    return operator.backupReceipt(this.sender(options), db, startBackup(to), 'start');
  }

  backupStatus(db: string, options?: CallOptions): Promise<BackupStatusReceipt> {
    return operator.backupReceipt(this.sender(options), db, backupStatus(), 'status');
  }

  cancelBackup(db: string, options?: CallOptions): Promise<CancelBackupReceipt> {
    return operator.backupReceipt(this.sender(options), db, cancelBackup(), 'cancel');
  }

  /**
   * Start a logical export of `db`. After a lost reply read `exportStatus`;
   * do not send the start again.
   */
  startExport(db: string, scope?: ExportScope, options?: CallOptions): Promise<ExportStartReceipt> {
    return operator.exportStarted(this.sender(options), db, startExport(db, scope));
  }

  exportStatus(db: string, options?: CallOptions): Promise<ExportStatusReceipt> {
    return operator.exportState(this.sender(options), db, exportStatus());
  }

  cancelExport(db: string, options?: CallOptions): Promise<ExportCancelReceipt> {
    return operator.exportCancelled(this.sender(options), db, cancelExport());
  }

  // ── SCRAM user provisioning ───────────────────────────────────────

  /**
   * Create a SCRAM-authenticatable user (one that can log in over the wire).
   * Requires a superuser session AND an HMAC confirmation tag — the tag is
   * unconditional (every call signs it), mirroring `setSuperuser`'s gate
   * (task #604). The server runs Argon2id with its KDF defaults and writes
   * the durable user record, under the name in lower case and in its common
   * Unicode form: the reply has the stored name. `roles` are labels of the
   * application and give no rights; `superuser` and `replicator` are refused
   * there, use `setSuperuser` and `setReplicator`.
   */
  async createScramUser(
    name: string,
    password: string,
    roles: string[] = [],
    options?: CallOptions,
  ): Promise<ScramUserCreated> {
    return createScramUser(name, password, roles, this.sender(options), (canonical) => this.hmacTagHex(canonical));
  }

  /**
   * Grant or revoke superuser status on an existing SCRAM-directory user
   * (top-level `DbRequest::SetSuperuser`, NOT a `BatchOp`). Requires an
   * already-superuser session AND an HMAC confirmation tag — the tag is
   * unconditional (every call signs it via this session's HMAC key).
   * Mirrors `createScramUser`'s top-level shape; the signed wire op is
   * built by the `setSuperuser` admin builder.
   */
  async setSuperuser(user: string, on: boolean, options?: CallOptions): Promise<SuperuserSet> {
    return setSuperuser(user, on, this.sender(options), (canonical) => this.hmacTagHex(canonical));
  }

  /**
   * Grant or revoke replicator status on an existing SCRAM-directory user
   * (top-level `DbRequest::SetReplicator`, NOT a `BatchOp`, task #621).
   * Requires an already-superuser session AND an HMAC confirmation tag —
   * the tag is unconditional (every call signs it via this session's HMAC
   * key). Mirrors `setSuperuser`'s top-level shape and gate exactly; the
   * signed wire op is built by the `setReplicator` admin builder.
   */
  async setReplicator(user: string, on: boolean, options?: CallOptions): Promise<ReplicatorSet> {
    return setReplicator(user, on, this.sender(options), (canonical) => this.hmacTagHex(canonical));
  }

  /** List the authenticated principal's auth keys. Forbidden over the browser-profile channel; REST has no client binding (server enforces). */
  async listAuthKeys(options?: AuthKeyListOptions & CallOptions): Promise<AuthKeysListed> {
    assertAuthKeyChannelAllowed(this._channelBinding);
    return sendListAuthKeys(this.sender(options), withoutSignal(options));
  }

  /** Begin auth-key enrollment: the server issues a challenge. */
  async beginAuthKeyEnrollment(
    publicKey: Uint8Array,
    label: string,
    options?: AuthKeyEnrollmentOptions & CallOptions,
  ): Promise<AuthKeyEnrollmentChallenge> {
    assertAuthKeyChannelAllowed(this._channelBinding);
    return sendBeginAuthKeyEnrollment(this.sender(options), publicKey, label, withoutSignal(options));
  }

  /** What the new key signs for `addAuthKey`: this session's server and account (or `forUser`). */
  authKeyEnrollmentTranscript(
    publicKey: Uint8Array,
    challenge: Omit<AuthKeyEnrollmentChallenge, 'user'>,
    options?: AuthKeyListOptions,
  ): Uint8Array {
    const account = options?.forUser ?? this._normalizedUser;
    return buildAuthKeyEnrollmentTranscript(this.platform, this._serverPubKey, account, publicKey, challenge);
  }

  /** Complete auth-key enrollment with the transcript signature. */
  async addAuthKey(
    challengeId: string,
    publicKey: Uint8Array,
    signature: Uint8Array,
    options?: AuthKeyAddOptions & CallOptions,
  ): Promise<AuthKeyAdded> {
    assertAuthKeyChannelAllowed(this._channelBinding);
    return sendAddAuthKey(this.sender(options), challengeId, publicKey, signature, withoutSignal(options));
  }

  /** Revoke an auth key by id. */
  async revokeAuthKey(kid: string, options?: AuthKeyRevokeOptions & CallOptions): Promise<AuthKeyRevoked> {
    assertAuthKeyChannelAllowed(this._channelBinding);
    return sendRevokeAuthKey(this.sender(options), kid, withoutSignal(options));
  }

  /**
   * Change the password for the currently-authenticated user (spec §12.5):
   * challenge, then SCRAM proof-of-old-password + pre-derived new
   * credentials. `activeKeys` is mandatory: `'keep_active'` keeps the login
   * keys, `'revoke_all'` revokes every one. On success every session of this
   * user ends, this one included: the client closes, later requests reject
   * with {@link PasswordChangedError}; log in with the new password.
   * A reconnect from `reconnectState()` keeps the username it needs.
   * In a session opened with the bootstrap token, `oldPassword` is that token:
   * the account's first password can be chosen there, once.
   */
  async changePassword(
    oldPassword: string,
    newPassword: string,
    activeKeys: ActiveKeysChoice,
    options?: CallOptions,
  ): Promise<void> {
    await changePassword(oldPassword, newPassword, activeKeys, this.platform, this._internalIdentity, this._normalizedUser, this._channelBinding, this.sender(options));
    this.channel.fail(new PasswordChangedError());
  }

  /**
   * Resolve a username to its real server-assigned `principal64` — a stable
   * 64-bit projection of the random 128-bit `user_id` the directory mints at
   * user creation (task #548). Backed by `ListOp::Users` against the durable
   * principal directory; this is a real network round-trip, NOT a
   * client-side hash.
   *
   * Required by callers of `chown` / `addGroupMember` / `removeGroupMember`,
   * whose wire parameter is a `u64` principal id (never a username string).
   * Throws `Error("no such user: <username>")` when the name is unknown.
   *
   * Uses the `"default"` db context like other Root-scoped admin convenience
   * calls on this client — `ListOp::Users` is authorised at
   * `ResourcePath::Root` (admin_list.rs:77-80) and is NOT database-scoped
   * server-side, so any db context the caller can traverse works; `"default"`
   * matches the established pattern in `createUser`/`grantRole` callers.
   */
  async resolvePrincipal(username: string, options?: CallOptions): Promise<bigint> {
    return resolvePrincipal(username, (execDb, execBatch) => this.execute(execDb, execBatch, undefined, options));
  }

  /**
   * Open a server-side cursor over `query` on database `db` and return an
   * idiomatic {@link CursorIterator} — usable via
   * `for await (const record of client.streamCursor(...)) { ... }`.
   * `pageSize` bounds each page; change it with `setPageSize`. The cursor gives
   * all rows: with a query that has `limit()`, `offset()`, `page()` or `after()`
   * the first `next()` throws and sends nothing. `options.signal`
   * aborts the page fetches, never the closing `cancel_cursor`.
   */
  streamCursor(
    db: string,
    query: ReadQuery | QueryBuildable,
    pageSize: number,
    options?: CallOptions,
  ): CursorIterator {
    return new CursorIterator(
      (req) => this.channel.send(req, (req as { op?: string }).op === 'cancel_cursor' ? undefined : options),
      db,
      query,
      pageSize,
    );
  }

  /**
   * @internal Used by the Node binding and tests; not part of the public API.
   *
   * Send a raw cursor-lifecycle request (`create_cursor` / `fetch_next` /
   * `cancel_cursor`, as built by `builders/cursor.ts`) and return the decoded
   * `DbResponse`, so a test can drive a follow-up request against the id of a
   * live {@link CursorIterator}.
   */
  async probeCursorOp(
    req: CreateCursorRequest | FetchNextRequest | CancelCursorRequest,
    options?: CallOptions,
  ): Promise<Record<string, unknown>> {
    return this.channel.send(req, options);
  }

  /**
   * Poll a DDL operation's status by its operation ID.
   *
   * Returns the full `DdlOpStatus` if found, `null` if the operation is unknown
   * (GC'd, never existed, or a pre-RFC op that had no op_id).
   *
   * This is the mechanism that allows a client to learn whether a crashed-and-recovered
   * DDL op actually completed after a server restart.
   *
   * @throws {ShamirDbError} If the server returns an error (including `not_supported`
   *   for old servers that don't understand this request).
   */
  async getDdlOpStatus(
    db: string,
    repo: string,
    table: string,
    opId: string,
    options?: CallOptions,
  ): Promise<DdlOpStatus | null> {
    return getDdlOpStatus(db, repo, table, opId, this.sender(options));
  }

  /**
   * Return a bound {@link Db} handle for `name`. Subsequent calls via
   * the handle (`db.run(...)`, `db.query(...)`, `db.batch(...)`, etc.)
   * automatically thread the client and database name — no re-threading.
   */
  db(name: string): Db {
    return new Db(this, name);
  }

  /** @internal Used by the Node binding; not part of the public API. */
  pushNamer(db: string, op: object): (data: Uint8Array) => Promise<Record<string, unknown>> {
    return this.channel.pushNamer(db, op);
  }

  /** @internal Used for session-owned subscription demuxing. */
  get subscriptions(): SubscriptionRouter {
    return this.subscriptionRouter;
  }

  /**
   * End this session on the server, then erase its handle, holder key and
   * identity and close. With `otherSessions` every other session of this
   * user ends too. Resolves to the number of sessions ended; the secrets are
   * erased even when the request fails. Enrolled login keys are untouched.
   */
  async logout(options: LogoutOptions & CallOptions = {}): Promise<number> {
    this._endsOnClose = false;
    this.channel.closeByCaller();
    try {
      return await logoutSession(options, this.sender(options));
    } finally {
      this.setKeepalive(null);
      this.channel.fail(new LoggedOutError());
      for (const secret of [this._internalIdentity, this._generationNonce, this._connectionNonce]) secret.fill(0);
      this._handle.destroy();
      this._holder.destroy?.();
    }
  }

  /** Superuser: end the sessions of `user`, or the one with `session` as `session_handle`. */
  async kickSessions(user: string, session?: number | bigint, options?: CallOptions): Promise<number> {
    return kickSessions(user, session, this.sender(options), (canonical) => this.hmacTagHex(canonical));
  }

  /**
   * How long the connection may send nothing before the client pings by itself
   * (milliseconds), so that a session which only holds subscriptions is not
   * dropped as idle; `null` or `0` switches it off. On by default, at three
   * minutes. The timer never keeps a Node process running.
   *
   * Re-applying the period already in force does nothing: restarting the
   * schedule would re-anchor the quiet clock and could push the next ping
   * past the server's idle limit. The schedule is a chain of one-shot
   * timeouts anchored on the monotonic time of the last frame that actually
   * left the channel: traffic mid-period reschedules only the remainder, so
   * the ping fires exactly one quiet period after the last real send — a
   * request that was queued, dropped or failed to send is not activity.
   */
  setKeepalive(quietMs: number | null): void {
    const next = quietMs !== null && quietMs > 0 ? quietMs : null;
    if (next === this._keepaliveQuietMs) return;
    this._keepaliveQuietMs = next;
    if (this._keepalive !== undefined) clearTimeout(this._keepalive);
    this._keepalive = undefined;
    const generation = ++this._keepaliveGeneration;
    if (next === null) return;
    const arm = (delay: number): void => {
      this._keepalive = setTimeout(tick, delay);
      (this._keepalive as { unref?: () => void }).unref?.();
    };
    const armAfterTraffic = (): void => {
      if (generation !== this._keepaliveGeneration || this._keepaliveQuietMs !== next || this.channel.isClosed) return;
      arm(Math.max(0, next - this.channel.msSinceLastSend()));
    };
    const tick = (): void => {
      // A stale callback of a schedule that was replaced or switched off.
      if (generation !== this._keepaliveGeneration || this._keepaliveQuietMs !== next) return;
      this._keepalive = undefined;
      if (this.channel.isClosed) {
        this._keepaliveQuietMs = null;
        return;
      }
      const remaining = next - this.channel.msSinceLastSend();
      if (remaining > 0) {
        // Traffic mid-period: wait only the rest of the quiet period.
        arm(remaining);
        return;
      }
      const ping = this.channel.send({ op: 'ping' }, undefined, undefined, DEFAULT_KEEPALIVE_PING_TIMEOUT_MS);
      void ping.then(
        () => {
          if (generation !== this._keepaliveGeneration || this._keepaliveQuietMs !== next || this.channel.isClosed) return;
          armAfterTraffic();
        },
        (error: unknown) => {
          if (error instanceof ShamirTimeoutError) {
            if (!this.channel.isClosed) {
              this.channel.fail(new ConnectionLostError('keepalive ping timed out', false));
            }
            return;
          }
          if (generation !== this._keepaliveGeneration || this._keepaliveQuietMs !== next || this.channel.isClosed) return;
          // A non-terminal error reply leaves the channel usable; try again
          // after another quiet period. Channel loss clears this schedule.
          armAfterTraffic();
        },
      );
    };
    arm(Math.max(0, next - this.channel.msSinceLastSend()));
  }

  /**
   * End the session, which gives its place back (an account has 16), and close.
   * A client whose session is to be resumed (`reconnectState()`,
   * `sessionHandle()` or `holderSigner()` was taken) only closes, as
   * {@link disconnect}. Idempotent.
   */
  async close(): Promise<void> {
    if (this._endsOnClose && !this.channel.isClosed) {
      this._endsOnClose = false;
      this.channel.closeByCaller();
      try {
        await this.channel.send({ op: 'logout', other_sessions: false }, { signal: AbortSignal.timeout(CLOSE_LOGOUT_MS) });
      } catch {
        // Unanswered, the session ends by the server's own rules.
      }
    }
    await this.disconnect();
  }

  /**
   * Close the connection only (normal closure): the session stays until the
   * server ends it by its own rules and counts against the account meanwhile.
   */
  async disconnect(): Promise<void> {
    this._endsOnClose = false;
    this.setKeepalive(null);
    await this.channel.close();
  }
}

