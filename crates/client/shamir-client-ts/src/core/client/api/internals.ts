import type { Platform, Socket } from '../../support/platform.js';
import type { BatchResponse } from '../../types/write/batch.js';
import type { HmacSigner } from '../../types/access/admin.js';
import type { KdfParams } from '../../protocol/scram.js';
import type { ChannelBinding } from '../../protocol/session/binding.js';
import type { ActiveKeysChoice } from '../../builders/admin/auth-key/model.js';
import { ShamirTimeoutError, ShamirDbError, dbFaultDetail } from '../../support/errors.js';
import { DEFAULT_HANDSHAKE_TIMEOUT_MS } from '../../types/connection.js';
import {
  buildAuthMessageCp,
  computeClientProof,
  normalizeUsername,
} from '../../protocol/scram.js';
import { canonicalDbRequest } from '../../protocol/hmac.js';
import {
  setSuperuser as buildSetSuperuserOp,
  setReplicator as buildSetReplicatorOp,
  logout as buildLogoutOp,
  kickSessions as buildKickSessionsOp,
} from '../../builders/admin/index.js';
import { listUsers } from '../../builders/ddl/index.js';
import type { DdlOpStatus } from '../../types/write/batch.js';
import type { DictionaryCache } from '../../support/dictionary/dictionary-cache.js';
import {
  decodeResultDvalMap,
  type DictionaryRefresher,
  type ResultDvalDecodeResult,
} from '../../support/interner-ops.js';

/**
 * Bound a whole login, dial included, by `timeoutMs`; absent is
 * {@link DEFAULT_HANDSHAKE_TIMEOUT_MS}, `0` no deadline. `open` reports the
 * socket it dialed; it is closed when the deadline wins, and a session that
 * opens afterwards is closed too.
 */
export async function withHandshakeTimeout<T extends { framer: { close(): Promise<unknown> } }>(
  configured: number | undefined,
  open: (dialed: (socket: Socket) => void) => Promise<T>,
): Promise<T> {
  const timeoutMs = configured ?? DEFAULT_HANDSHAKE_TIMEOUT_MS;
  if (timeoutMs <= 0) return open(() => {});
  let socket: Socket | undefined;
  let expired = false;
  const attempt = open((dialed) => {
    socket = dialed;
    if (expired) void dialed.close();
  });
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      expired = true;
      reject(new ShamirTimeoutError('handshake', timeoutMs));
      void socket?.close();
    }, timeoutMs);
  });
  try {
    return await Promise.race([attempt, deadline]);
  } catch (e) {
    if (expired) attempt.then((late) => void late.framer.close(), () => {});
    throw e;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Project the decoded `DVal` result value of a CALL (`QueryResult.value`,
 * field-id-wire.md §13 and the map-results addendum §2(a)): its `K(F)` map
 * keys are translated back to spellings through the producing repo's
 * delivered dictionary (`CallOp.repo`). A missing id triggers ONE explicit
 * refresh of that repo and a retry; a second miss returns the typed
 * WireFault code 1 `unknown_field_id` fault object.
 */
export async function decodeCallResultValue(
  cache: DictionaryCache,
  database: string,
  producingRepo: string,
  resultValue: unknown,
  refresh?: DictionaryRefresher,
): Promise<ResultDvalDecodeResult> {
  return decodeResultDvalMap(cache, database, producingRepo, resultValue, refresh);
}

export async function getDdlOpStatus(
  db: string,
  repo: string,
  table: string,
  opId: string,
  sendDbRequest: (req: object) => Promise<Record<string, unknown>>,
): Promise<DdlOpStatus | null> {
  const r = await sendDbRequest({
    op: 'get_ddl_op_status',
    db,
    repo,
    table,
    op_id: opId,
  });
  if (r.kind === 'ddl_op_status') {
    return (r.status as DdlOpStatus | null) ?? null;
  }
  if (r.kind === 'error') {
    // Numeric WireFault: no server text; render the prose locally.
    const code = r.code as string;
    throw new ShamirDbError(code, dbFaultDetail(code));
  }
  throw new Error(`unexpected DbResponse kind for getDdlOpStatus: ${r.kind as string}`);
}

/** Result of {@link ShamirClient.txBegin} (`DbResponse::TxOpened`). */
export interface TxOpened {
  /** Opaque handle for subsequent txExecute/txCommit/txRollback (`bigint` above 2^53). */
  tx_handle: number | bigint;
  /** MVCC version the transaction's snapshot reads at; a `bigint`, also when small. */
  snapshot_version: bigint;
  /** Effective isolation (`"snapshot"` | `"serializable"`). */
  isolation: string;
}

/** Result of {@link ShamirClient.createScramUser} (`DbResponse::UserCreated`). */
export interface ScramUserCreated {
  /** Echoed user name (post-normalisation). */
  name: string;
  /** Stable 16-byte user id assigned by the directory. */
  user_id: Uint8Array;
}

/** Result of {@link ShamirClient.setSuperuser} (`DbResponse::SuperuserSet`). */
export interface SuperuserSet {
  /** Echoed target username. */
  user: string;
  /** Echoed requested state (`true` = granted, `false` = revoked). */
  on: boolean;
}

/** Result of {@link ShamirClient.setReplicator} (`DbResponse::ReplicatorSet`). */
export interface ReplicatorSet {
  /** Echoed target username. */
  user: string;
  /** Echoed requested state (`true` = granted, `false` = revoked). */
  on: boolean;
}

/**
 * Race an in-flight `openSocket` promise against a connect deadline (Finding
 * 2.2). If the socket resolves after the timeout already fired, it is closed so
 * no descriptor leaks. `timeoutMs <= 0` disables the bound (awaits the socket
 * directly).
 */
export async function withConnectTimeout(
  socketPromise: Promise<import('../../support/platform.js').Socket>,
  timeoutMs: number,
): Promise<import('../../support/platform.js').Socket> {
  if (timeoutMs <= 0) return socketPromise;

  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(
      () => reject(new ShamirTimeoutError('connect', timeoutMs)),
      timeoutMs,
    );
    (timer as { unref?: () => void }).unref?.();
  });

  try {
    return await Promise.race([socketPromise, timeout]);
  } catch (e) {
    // If the socket eventually opens after we timed out, close it to avoid a
    // leaked connection.
    void socketPromise.then((s) => void s.close()).catch(() => {});
    throw e;
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

/** Extract the repo string from a table-ref wire value. */
export function tableRefToRepo(tableRef: unknown): string {
  if (Array.isArray(tableRef) && tableRef.length >= 1) {
    return String(tableRef[0]);
  }
  // Bare string = default repo "main".
  return 'main';
}

/**
 * Extract the repo from any data-op entry (INSERT/UPDATE/SET/DELETE/SELECT).
 * Returns `undefined` for non-data ops.
 */
export function extractRepo(entry: Record<string, unknown>): string | undefined {
  if ('insert_into' in entry) return tableRefToRepo(entry['insert_into']);
  if ('update' in entry) return tableRefToRepo(entry['update']);
  if ('set' in entry && !('key' in entry)) return undefined; // not a SetOp
  if ('set' in entry && 'key' in entry) return tableRefToRepo(entry['set']);
  if ('delete_from' in entry) return tableRefToRepo(entry['delete_from']);
  if ('from' in entry) {
    // ReadQuery: `from` is a TableRefWire — either a bare table name
    // (default repo "main"), a `[repo, table]` pair, OR a legacy form
    // `{ from: table, repo?: string }`. Resolve the repo from whichever
    // form is present so the interner cache is keyed correctly.
    const fromVal = entry['from'];
    if (Array.isArray(fromVal)) {
      return tableRefToRepo(fromVal);
    }
    const repo = entry['repo'];
    return typeof repo === 'string' ? repo : 'main';
  }
  return undefined;
}

/**
 * Detect if any query entry contains query-ref (`$query_ref`) or sub-batch
 * (`batch`) dependencies. When present, the server resolves intermediate
 * results by name-keyed field paths — requesting `result_encoding = 'id'`
 * would break those resolutions.
 */
export function batchHasRefs(
  queries: Record<string, Record<string, unknown>>,
): boolean {
  for (const entry of Object.values(queries)) {
    if ('batch' in entry) return true;
    if (hasQueryRef(entry)) return true;
  }
  return false;
}

/** Recursively check if a value contains `{ "$query": ... }` or `{ "$param": ... }`. */
function hasQueryRef(val: unknown): boolean {
  if (val === null || val === undefined) return false;
  if (typeof val !== 'object') return false;
  if (Array.isArray(val)) return val.some(hasQueryRef);
  const obj = val as Record<string, unknown>;
  if ('$query' in obj || '$param' in obj) return true;
  return Object.values(obj).some(hasQueryRef);
}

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
export async function createScramUser(
  name: string,
  password: string,
  roles: string[] = [],
  sendDbRequest: (req: object) => Promise<Record<string, unknown>>,
  hmacTagHex: (canonical: Uint8Array) => string,
): Promise<ScramUserCreated> {
  const canonical = canonicalDbRequest({ op: 'create_scram_user', name, password, roles });
  const r = await sendDbRequest({
    op: 'create_scram_user',
    name,
    password,
    roles,
    hmac: hmacTagHex(canonical),
  });
  if (r.kind === 'user_created') {
    return { name: r.name as string, user_id: r.user_id as Uint8Array };
  }
  throw new Error(
    `unexpected DbResponse kind for create_scram_user: ${r.kind}`,
  );
}

/**
 * Grant or revoke superuser status on an existing SCRAM-directory user
 * (top-level `DbRequest::SetSuperuser`, NOT a `BatchOp`). Requires an
 * already-superuser session AND an HMAC confirmation tag — the tag is
 * unconditional (every call signs it via this session's HMAC key).
 * Mirrors `createScramUser`'s top-level shape; the signed wire op is
 * built by the `setSuperuser` admin builder.
 */
export async function setSuperuser(
  user: string,
  on: boolean,
  sendDbRequest: (req: object) => Promise<Record<string, unknown>>,
  hmacTagHex: (canonical: Uint8Array) => string,
): Promise<SuperuserSet> {
  const r = await sendDbRequest(
    buildSetSuperuserOp({ hmacTagHex } as HmacSigner, user, on),
  );
  if (r.kind === 'superuser_set') {
    return { user: r.user as string, on: r.on as boolean };
  }
  throw new Error(
    `unexpected DbResponse kind for set_superuser: ${r.kind}`,
  );
}

/**
 * Grant or revoke replicator status on an existing SCRAM-directory user
 * (top-level `DbRequest::SetReplicator`, NOT a `BatchOp`, task #621).
 * Requires an already-superuser session AND an HMAC confirmation tag —
 * the tag is unconditional (every call signs it via this session's HMAC
 * key). Mirrors `setSuperuser`'s top-level shape and gate exactly; the
 * signed wire op is built by the `setReplicator` admin builder.
 */
export async function setReplicator(
  user: string,
  on: boolean,
  sendDbRequest: (req: object) => Promise<Record<string, unknown>>,
  hmacTagHex: (canonical: Uint8Array) => string,
): Promise<ReplicatorSet> {
  const r = await sendDbRequest(
    buildSetReplicatorOp({ hmacTagHex } as HmacSigner, user, on),
  );
  if (r.kind === 'replicator_set') {
    return { user: r.user as string, on: r.on as boolean };
  }
  throw new Error(
    `unexpected DbResponse kind for set_replicator: ${r.kind}`,
  );
}

/**
 * Change the password for the currently-authenticated user (spec §12.5).
 * Two-step flow over the active session: challenge (server issues fresh
 * nonce + echoes current salt/KDF), then verify (client submits SCRAM
 * proof-of-old-password + pre-derived new credentials). On success every
 * session of this user ends.
 *
 * `activeKeys` is mandatory and checked here, before anything is sent:
 * plain-JavaScript callers have no type checker.
 *
 * NOT available on resumed sessions — the client needs the normalized
 * username from the original SCRAM handshake to build `auth_message_cp`.
 */
export async function changePassword(
  oldPassword: string,
  newPassword: string,
  activeKeys: ActiveKeysChoice,
  platform: Platform,
  sessionId: Uint8Array,
  normalizedUser: string | undefined,
  binding: ChannelBinding | undefined,
  sendDbRequest: (req: object) => Promise<Record<string, unknown>>,
): Promise<void> {
  if (activeKeys !== 'keep_active' && activeKeys !== 'revoke_all') {
    throw new TypeError(
      "changePassword requires activeKeys: 'keep_active' (the login keys stay usable) " +
        "or 'revoke_all' (every login key is revoked); there is no default",
    );
  }
  if (normalizedUser === undefined || binding === undefined) {
    throw new Error(
      'changePassword requires a full connect() session (not resume)',
    );
  }
  assertPasswordPolicy(newPassword);

  // ── Step 1: challenge ──────────────────────────────────────────────
  const clientNonceCp = platform.randomBytes(32);
  const ch = await sendDbRequest({
    op: 'change_password_challenge',
    client_nonce_cp: clientNonceCp,
  });
  if (ch.kind !== 'change_password_challenge') {
    throw new Error(
      `unexpected DbResponse kind for change_password_challenge: ${ch.kind}`,
    );
  }

  const serverNonceCp = ch.server_nonce_cp as Uint8Array;
  const salt = ch.salt as Uint8Array;
  const kdf: KdfParams = {
    memoryKb: ch.kdf_memory_kb as number,
    time: ch.kdf_time as number,
    parallelism: ch.kdf_parallelism as number,
    argon2Version: ch.kdf_argon2_version as number,
  };

  // ── Step 2: build auth_message_cp + derive proofs ──────────────────
  // Uses the session's channel binding snapshotted at connect; transport
  // kind, binding mode and exporter MUST match the server's session values
  // bit-for-bit or the server's recomputation fails.
  const authMessageCp = buildAuthMessageCp({
    username: normalizedUser,
    sessionId,
    clientNonceCp,
    serverNonceCp,
    salt,
    kdf,
    transportKind: binding.transportKind,
    bindingMode: binding.bindingMode,
    channelBindingAtAuth: binding.exporter,
  });

  // Old-password proof: full SCRAM derivation against current salt/KDF.
  const oldProof = await computeClientProof(
    platform,
    oldPassword,
    salt,
    kdf,
    authMessageCp,
  );
  // Every derived key is wiped on every path.
  let newCreds: Awaited<ReturnType<typeof computeClientProof>> | undefined;
  try {
    // New credential material: fresh salt, same KDF params (server ignores
    // the client's KDF choice for new material per ChangePwApply). We only
    // need .storedKey and .serverKey — the dummy authMessage is required
    // by computeClientProof but its proof output is discarded.
    const newSalt = platform.randomBytes(16);
    newCreds = await computeClientProof(
      platform,
      newPassword,
      newSalt,
      kdf,
      new Uint8Array(1),
    );

    // ── Step 3: verify ───────────────────────────────────────────────
    const r = await sendDbRequest({
      op: 'change_password_verify',
      client_proof_old: oldProof.clientProof,
      new_salt: newSalt,
      new_stored_key: newCreds.storedKey,
      new_server_key: newCreds.serverKey,
      active_keys: activeKeys,
    });
    if (r.kind !== 'change_password_ok') {
      throw new Error(
        `unexpected DbResponse kind for change_password_verify: ${r.kind}`,
      );
    }
  } finally {
    for (const key of [oldProof.clientKey, oldProof.serverKey, newCreds?.clientKey, newCreds?.serverKey]) {
      key?.fill(0);
    }
  }
}

/** The policy the Rust SDK and the Node package apply to a new password. */
function assertPasswordPolicy(password: string): void {
  const chars = [...password];
  const reason =
    chars.length < 12 ? 'shorter than 12 characters'
      : chars.length > 1024 ? 'longer than 1024 characters'
        : password.trim() === '' ? 'only whitespace'
          : chars.every((c) => c === chars[0]) ? 'a single repeated character'
            : undefined;
  if (reason !== undefined) throw new TypeError(`new password refused: ${reason}`);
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
 * Throws `Error("no such user: <username>")` when the name is unknown. The name
 * is looked for as given, else in the form a login uses.
 *
 * Uses the `"default"` db context like other Root-scoped admin convenience
 * calls on this client — `ListOp::Users` is authorised at
 * `ResourcePath::Root` (admin_list.rs:77-80) and is NOT database-scoped
 * server-side, so any db context the caller can traverse works; `"default"`
 * matches the established pattern in `createUser`/`grantRole` callers.
 */
export async function resolvePrincipal(
  username: string,
  execute: (db: string, batch: object) => Promise<BatchResponse>,
): Promise<bigint> {
  const resp = await execute('default', {
    id: 'resolve-principal',
    queries: { u: listUsers() },
  });
  const rec = resp.results.u.records[0] as
    | Record<string, unknown>
    | undefined;
  const users =
    (rec?.users as Array<{
      name: string;
      principal64: number | bigint;
    }>) ?? [];
  const entry = users.find((u) => u.name === username)
    ?? users.find((u) => u.name === normalizeUsername(username));
  if (entry === undefined) {
    throw new Error(`no such user: ${username}`);
  }
  return BigInt(entry.principal64);
}


/** Options of {@link ShamirClient.logout}. */
export interface LogoutOptions {
  /** Also end every other session of this user. */
  otherSessions?: boolean;
}

/** The count of a `DbResponse::SessionsEnded` reply. */
function sessionsEnded(r: Record<string, unknown>): number {
  if (r.kind !== 'sessions_ended' || typeof r.count !== 'number') {
    throw new Error(`unexpected DbResponse kind for a session request: ${String(r.kind)}`);
  }
  if (r.user !== undefined && r.user !== null && typeof r.user !== 'string') {
    throw new Error('unexpected stored account on a session reply');
  }
  return r.count;
}

/** `logout`: resolves to the number of sessions the server ended. */
export async function logoutSession(
  options: LogoutOptions,
  sendDbRequest: (req: object) => Promise<Record<string, unknown>>,
): Promise<number> {
  return sessionsEnded(await sendDbRequest(buildLogoutOp(options.otherSessions)));
}

/** `kickSessions`: the signed wire op is built by the `kickSessions` admin builder. */
export async function kickSessions(
  user: string,
  session: number | bigint | undefined,
  sendDbRequest: (req: object) => Promise<Record<string, unknown>>,
  hmacTagHex: (canonical: Uint8Array) => string,
): Promise<number> {
  const request = buildKickSessionsOp({ hmacTagHex } as HmacSigner, user, session);
  return sessionsEnded(await sendDbRequest(request));
}
