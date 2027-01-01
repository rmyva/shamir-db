/**
 * Unit tests for ShamirClient — covers the two audit-fix areas in
 * `client.ts` (audit 2026-07-06 §1.2):
 *
 *   1. The `execute` / `tx_begin` / `tx_execute` request bodies must
 *      carry `query_version: CURRENT_QUERY_LANG_VERSION` (was a hardcoded
 *      stale `1` while the client already emits v2-only wire features).
 *   2. The reconnect bootstrap must read `server_query_version` from the
 *      session grant and propagate it into the new client.
 *
 * No live server — drives `ShamirClient.reconnect` through
 * `openFakeSessionClient` (real SHA-256 / Ed25519 crypto, scripted fake
 * peer) so we get a real `ShamirClient` instance with a working readLoop,
 * then captures the proof request frames the client sends for
 * `execute`/`txBegin`/`txExecute` and decodes the inner DbRequest to assert
 * on `query_version`. Request frames are sent ASYNCHRONOUSLY on a
 * serialized chain, so tests `waitFor` the frame before decoding it.
 */

import { describe, it, expect, afterEach, vi } from 'vitest';
import { encode } from '../../protocol/framing.js';
import { decodeDbRequest } from '../../support/wire-dict/root/request.js';
import { encodeDbResponse } from '../../support/wire-dict/root/response.js';
import {
  PasswordChangedError,
  QueryVersionIncompatibleError,
  ShamirDbError,
  ShamirTimeoutError,
  ConnectionLostError,
  isOutcomeUnknown,
} from '../../support/errors.js';
import { ShamirClient } from '../client.js';
import { SubscriptionHandle } from '../subscription-handle.js';
import {
  numericPushEnvelope,
  numericPushEnvelopeFromPayload,
  numericResponseEnvelope,
} from '../../support/wire-dict/__tests__/numeric-envelope.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../protocol/scram.js';
import type { Socket, Platform } from '../../support/platform.js';
import {
  decodeProofRequestFrame,
  SessionHandle,
} from '../../../session-wire/proof.js';
import { createMacHolderSigner } from '../../../session-wire/credential.js';
import {
  FakePeerSocket,
  openFakeSessionClient,
  waitFor,
  type FakeClientSession,
} from '../../../__tests__/connection/session-wire/session-peer.js';
import { DictionaryCache } from '../../support/dictionary/dictionary-cache.js';
import type {
  DictionarySnapshot,
} from '../../support/dictionary/dictionary-cache.js';
import {
  executeWithDictionary,
  parseDictionaryReceipt,
  prepareDictionaryRequest,
  wireDictionaryTransport,
} from '../../support/dictionary/dictionary-execute.js';
import { WireWriter } from '../../support/wire-dict/primitives/writer.js';
import type { BatchResponse } from '../../types/write/batch.js';
import type { WireValue } from '../../types/write/write.js';

// Track opened clients so afterEach can close them — otherwise the persistent
// readLoop keeps the socket handle alive and vitest hangs on exit.
const openedClients: ShamirClient[] = [];
afterEach(async () => {
  while (openedClients.length > 0) {
    const c = openedClients.pop()!;
    try {
      await c.close();
    } catch {
      /* socket may already be closed */
    }
  }
});

// ─── fake session bootstrap ─────────────────────────────────────────────────

/**
 * Boot a real `ShamirClient` through the reconnect flow over a scripted fake
 * peer (real crypto) via the shared helper, and register it for afterEach
 * cleanup.
 */
async function openSession(
  opts: Partial<Parameters<typeof openFakeSessionClient>[0]> = {},
): Promise<FakeClientSession> {
  const session = await openFakeSessionClient(opts);
  openedClients.push(session.client);
  return session;
}

/**
 * Push a fake server response for the given rid. The readLoop routes by
 * request id and decodes `res` (msgpack bytes) as the DbResponse.
 */
function pushDbResponse(
  socket: FakePeerSocket,
  rid: number,
  dbResponse: Record<string, unknown>,
): void {
  socket.pushFrame(numericResponseEnvelope(rid, encodeDbResponse(dbResponse as never)));
}

/**
 * Decode the LAST proof request frame the client sent as a request envelope
 * and return the inner DbRequest. `socket.bodySent` holds the unprefixed
 * frame bodies in send order; the first TWO are the reconnect handshake
 * (reconnect request + proof), everything after is a proof request frame.
 *
 * Requests are sent asynchronously on a serialized chain, so callers must
 * `waitFor(() => socket.bodySent.length >= n)` before decoding.
 */
function decodeLastRequest(session: FakeClientSession): Record<string, unknown> {
  const body = session.socket.bodySent[session.socket.bodySent.length - 1]!;
  const envelope = decodeProofRequestFrame(body).envelope;
  return decodeDbRequest(envelope.body) as unknown as Record<string, unknown>;
}

// ─── tests ──────────────────────────────────────────────────────────────────

describe('ShamirClient.reconnect (unit, fake WS peer)', () => {
  it('reconnectState carries the handle, the holder and the server pin together', async () => {
    const { client } = await openSession();
    const state = client.reconnectState();
    expect(state.handle).toBe(client.sessionHandle());
    expect(state.holder).toBe(client.holderSigner());
    expect(state.trustedPin).toHaveLength(32);
    expect(Array.from(state.trustedPin)).toEqual(Array.from(client.trustedPin()));
  });

  it('negotiates the highest common major from the grant range into the new client', async () => {
    const session = await openSession({ serverQueryVersionMin: 1, serverQueryVersionMax: 8 });
    expect(session.client.serverQueryVersion()).toBe(5);
    expect(session.grant.serverQueryVersion).toBe(8);
    expect(session.grant.serverQueryVersionMin).toBe(1);
  });

  it('a disjoint grant range fails the connection with the typed error', async () => {
    const err = await openSession({ serverQueryVersionMin: 1, serverQueryVersionMax: 4 })
      .then(() => null, (e: unknown) => e);
    expect(err).toBeInstanceOf(QueryVersionIncompatibleError);
    const typed = err as InstanceType<typeof QueryVersionIncompatibleError>;
    expect(typed.code).toBe('query_version_incompatible');
    expect([typed.clientMin, typed.clientMax]).toEqual([5, 5]);
    expect([typed.serverMin, typed.serverMax]).toEqual([1, 4]);
  });

  it('a legacy scalar grant (unannounced) fails the connection with the typed error', async () => {
    const err = await openSession({ serverQueryVersionMin: null, serverQueryVersion: 4 })
      .then(() => null, (e: unknown) => e);
    expect(err).toBeInstanceOf(QueryVersionIncompatibleError);
    const typed = err as InstanceType<typeof QueryVersionIncompatibleError>;
    expect(typed.code).toBe('query_version_incompatible');
    expect([typed.clientMin, typed.clientMax]).toEqual([5, 5]);
    expect([typed.serverMin, typed.serverMax]).toEqual([null, 4]);
  });
});

describe('ShamirClient request bodies carry CURRENT_QUERY_LANG_VERSION', () => {
  /**
   * Reconnect a client whose peer announces the range `[1, 5]` (the common
   * major 5 negotiates) to obtain a real instance with a working readLoop,
   * then exercise the request path under test.
   */
  // No request deadline: these tests read the frame before they answer it, and
  // the peer's 250 ms default expires first on a loaded machine.
  async function resumeV2Client(): Promise<FakeClientSession> {
    return openSession({ serverQueryVersion: 5, requestTimeoutMs: 0 });
  }

  it('execute() sends query_version = CURRENT_QUERY_LANG_VERSION (not the stale 1)', async () => {
    const session = await resumeV2Client();
    const { client, socket } = session;
    // Push the response that execute() expects BEFORE the call — request ids
    // start at 1, and execute() resolves on DbResponse::Batch. The pending
    // slot is registered synchronously, so the early reply is safe even
    // though the request frame is sent asynchronously.
    pushDbResponse(socket, 1, {
      kind: 'batch',
      response: {
        id: 1,
        results: {},
        execution_plan: [],
        execution_time_us: 0,
      },
    });

    await client.execute('mydb', { id: 1, queries: {} });

    await waitFor(() => socket.bodySent.length >= 3, 30_000, 'execute request frame');
    const req = decodeLastRequest(session);
    expect(req['op']).toBe('execute');
    expect(req['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    // Sanity: assert against the constant, not a magic number, so the test
    // does not silently go stale if the constant changes. AND assert it is
    // not the old hardcoded 1.
    expect(req['query_version']).not.toBe(1);
  });

  it('txBegin preserves the effective timeout pair as bigints and uses current query version', async () => {
    const session = await resumeV2Client();
    const { client, socket } = session;
    pushDbResponse(socket, 1, {
      kind: 'tx_opened',
      tx_handle: 42,
      snapshot_version: 7,
      isolation: 'snapshot',
      idle_timeout_secs: 30,
      lifetime_secs: 300,
    });

    await expect(client.txBegin('mydb', 'main')).resolves.toEqual({
      tx_handle: 42,
      snapshot_version: 7n,
      isolation: 'snapshot',
      idle_timeout_secs: 30n,
      lifetime_secs: 300n,
    });

    await waitFor(() => socket.bodySent.length >= 3, 30_000, 'tx_begin request frame');
    const req = decodeLastRequest(session);
    expect(req['op']).toBe('tx_begin');
    expect(req['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    expect(req['query_version']).not.toBe(1);
  });

  it('txBegin keeps both optional timing fields absent for older servers', async () => {
    const session = await resumeV2Client();
    const { client, socket } = session;
    pushDbResponse(socket, 1, {
      kind: 'tx_opened',
      tx_handle: 42,
      snapshot_version: 7,
      isolation: 'snapshot',
    });

    await expect(client.txBegin('mydb', 'main')).resolves.toEqual({
      tx_handle: 42,
      snapshot_version: 7n,
      isolation: 'snapshot',
    });
  });

  it('txCommit opts into v3 and rejects missing committed visibility', async () => {
    const session = await resumeV2Client();
    const { client, socket } = session;
    const pending = client.txCommit('mydb', 7);
    await waitFor(() => socket.bodySent.length >= 3, 30_000, 'tx_commit request frame');
    expect(decodeLastRequest(session)['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    pushDbResponse(socket, 1, {
      kind: 'tx_committed',
      transaction: { tx_id: 7, status: 'committed', materialized: true },
    });
    await expect(pending).rejects.toThrow('malformed transaction visibility metadata');
  });

  it('txCommit preserves pending, WAL warnings and lossless prefix positions', async () => {
    const session = await resumeV2Client();
    const { client, socket } = session;
    const pending = client.txCommit('mydb', 7);
    await waitFor(() => socket.bodySent.length >= 3, 30_000, 'tx_commit request frame');
    const transaction = {
      tx_id: 7,
      status: 'committed',
      materialized: false,
      // Numeric WireFault on the wire: code 14 = wal_durability.
      error: { code: 14 },
      visibility: {
        variant: 'pending',
        visible_through: 9007199254740992n,
        blocking_version: 9007199254740993n,
        reason: 'timeout',
      },
    };
    pushDbResponse(socket, 1, { kind: 'tx_committed', transaction });
    expect(await pending).toEqual({
      ...transaction,
      // The decoded WireFault {code:14} folds to its stable public label.
      error: 'wal_durability',
      tx_id: 7n,
      visibility: {
        state: 'pending',
        visible_through: 9007199254740992n,
        blocking_version: 9007199254740993n,
        reason: 'timeout',
      },
    });
  });

  it('txExecute() sends query_version = CURRENT_QUERY_LANG_VERSION (not the stale 1)', async () => {
    const session = await resumeV2Client();
    const { client, socket } = session;
    pushDbResponse(socket, 1, {
      kind: 'tx_batch',
      response: {
        id: 1,
        results: {},
        execution_plan: [],
        execution_time_us: 0,
      },
    });

    await client.txExecute('mydb', 99, { id: 1, queries: {} });

    await waitFor(() => socket.bodySent.length >= 3, 30_000, 'tx_execute request frame');
    const req = decodeLastRequest(session);
    expect(req['op']).toBe('tx_execute');
    expect(req['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    expect(req['query_version']).not.toBe(1);
  });

  it('probeCursorOp() stamps the negotiated major when the caller omits query_version', async () => {
    const session = await resumeV2Client();
    const { client, socket } = session;
    // A cursor requires the main repo's scope; avoid an interner dump.
    client.dictionaries.applySnapshots([{
      database: 'mydb', repo: 'main', incarnation: incBytes(),
      watermark: 0n, complete: true, entries: [],
    }]);
    pushDbResponse(socket, 1, {
      kind: 'batch',
      response: { id: 1, results: {}, execution_plan: [], execution_time_us: 0 },
    });
    await client.probeCursorOp({ op: 'create_cursor', db: 'mydb', query: { from: 'users' }, page_size: 25 });
    await waitFor(() => socket.bodySent.length >= 3, 30_000, 'create_cursor request frame');
    const req = decodeLastRequest(session);
    expect(req['op']).toBe('create_cursor');
    expect(req['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    expect(req['query_version']).not.toBe(0);
  });
});

// ─── Finding 2.1: typed error surface (ShamirDbError) ────────────────────────

describe('ShamirClient — typed DbResponse::Error surface (Finding 2.1)', () => {
  // No request deadline: these tests read the frame before they answer it, and
  // the peer's 250 ms default expires first on a loaded machine. The announced
  // range `[1, 5]` negotiates 5.
  async function resumeV2Client(): Promise<FakeClientSession> {
    return openSession({ serverQueryVersion: 5, requestTimeoutMs: 0 });
  }

  it('rejects with a typed ShamirDbError carrying code + retryable=false for a fatal code', async () => {
    const { client, socket } = await resumeV2Client();
    // Numeric WireFault on the wire (FK1 §15): code only, NO message member.
    pushDbResponse(socket, 1, {
      kind: 'error',
      code: 'validation',
    });

    const err = await client
      .execute('mydb', { id: 1, queries: {} })
      .then(
        () => {
          throw new Error('expected rejection');
        },
        (e) => e,
      );

    expect(err).toBeInstanceOf(ShamirDbError);
    expect(err.code).toBe('validation');
    expect(err.retryable).toBe(false);
    // Message continuity: still carries the [code]: prose form, rendered
    // LOCALLY from the code -> text table (no server text on the wire).
    expect(err.message).toContain('[validation]');
    expect(err.message).not.toContain('unknown alias');
  });

  it('keeps an unknown numeric fault non-retryable and preserves request-aware outcome', async () => {
    const { client, socket } = await resumeV2Client();
    const unknownReply = Uint8Array.of(0x81, 0x0e, 0x81, 0x00, 0xcd, 0xff, 0xff);
    socket.pushFrame(numericResponseEnvelope(1, unknownReply));
    const write: unknown = await client.execute('mydb', { id: 1, queries: {} })
      .then(() => null, (e: unknown) => e);
    expect(write).toMatchObject({
      code: 'unknown_fault(65535)',
      retryable: false,
      unknownOutcome: true,
    });
    expect(isOutcomeUnknown(write)).toBe(true);

    const { client: readClient, socket: readSocket } = await resumeV2Client();
    readSocket.pushFrame(numericResponseEnvelope(1, unknownReply));
    const read: unknown = await readClient.execute('mydb', { id: 1, queries: { read: { from: 'items' } } })
      .then(() => null, (e: unknown) => e);
    expect(read).toMatchObject({
      code: 'unknown_fault(65535)',
      retryable: false,
      outcome: 'not_applied',
      unknownOutcome: false,
    });
    expect(isOutcomeUnknown(read)).toBe(false);
  });

  it('renders invalid_request prose locally from the numeric fault code', async () => {
    const { client, socket } = await resumeV2Client();
    // Message-less WireFault: the SDK renders the detail locally; no server
    // text exists to preserve.
    pushDbResponse(socket, 1, { kind: 'error', code: 'invalid_request' });
    const err = await client.execute('mydb', { id: 1, queries: {} }).then(() => null, (e) => e);
    expect(err).toMatchObject({ code: 'invalid_request', detail: 'Invalid request' });
  });

  it('classifies transient codes as retryable=true', async () => {
    const { client, socket } = await resumeV2Client();
    pushDbResponse(socket, 1, {
      kind: 'error',
      code: 'tx_conflict',
    });

    const err = await client
      .execute('mydb', { id: 1, queries: {} })
      .then(
        () => {
          throw new Error('expected rejection');
        },
        (e) => e,
      );

    expect(err).toBeInstanceOf(ShamirDbError);
    expect(err.code).toBe('tx_conflict');
    expect(err.retryable).toBe(true);
  });

  it('txCommit rejects an aborted commit, keeping its WAL admission reason', async () => {
    const { client, socket } = await resumeV2Client();
    const pending = client.txCommit('mydb', 7);
    pushDbResponse(socket, 1, {
      kind: 'tx_committed',
      // Numeric WireFault on the wire: code 19 = wal_retention_exceeded.
      transaction: { tx_id: 7, status: 'aborted', reason: { code: 19 }, materialized: false },
    });
    await expect(pending).rejects.toMatchObject({
      name: 'ShamirDbError',
      code: 'wal_retention_exceeded',
      retryable: true,
      transaction: { status: 'aborted', reason: 'wal_retention_exceeded', materialized: false },
    });
  });

  it('txCommit rejects an indeterminate commit as an unknown outcome', async () => {
    const { client, socket } = await resumeV2Client();
    const pending = client.txCommit('mydb', 7);
    pushDbResponse(socket, 1, {
      kind: 'tx_committed',
      transaction: { tx_id: 7, status: 'indeterminate', commit_version: 9n, materialized: false },
    });
    const error: unknown = await pending.then(() => 'resolved', (e: unknown) => e);
    expect(error).toMatchObject({ code: 'wal_requires_reopen', transaction: { status: 'indeterminate' } });
    expect(isOutcomeUnknown(error)).toBe(true);
  });

  it('reconnectState() carries the request deadline to the successor', async () => {
    const { client } = await resumeV2Client();
    expect(client.reconnectState().requestTimeoutMs).toBe(0);
  });

  it('classifies wal_retention_exceeded as retryable=true (S5c-X)', async () => {
    const { client, socket } = await resumeV2Client();
    // Commit admission refused while the retained sealed WAL exceeds
    // `durability.wal_retention_max_bytes` under `refuse_writes`; the
    // refusal clears by itself once the drainer truncates the WAL.
    pushDbResponse(socket, 1, {
      kind: 'error',
      code: 'wal_retention_exceeded',
    });

    const err = await client
      .execute('mydb', { id: 1, queries: {} })
      .then(
        () => {
          throw new Error('expected rejection');
        },
        (e) => e,
      );

    expect(err).toBeInstanceOf(ShamirDbError);
    expect(err.code).toBe('wal_retention_exceeded');
    expect(err.retryable).toBe(true);
  });
});

// ─── Finding 2.2: request/connect timeouts ───────────────────────────────────

describe('ShamirClient — request/connect timeouts (Finding 2.2)', () => {
  it('rejects a never-answered request with a retryable ShamirTimeoutError', async () => {
    vi.useFakeTimers();
    try {
      const session = await openSession({ requestTimeoutMs: 50, serverQueryVersion: 5 });
      const { client } = session;

      // ping() never gets a response — the client-side deadline must fire.
      const p = client.ping();
      // Attach a catch synchronously so the eventual rejection is not
      // "unhandled" while we advance timers.
      const settled = p.then(
        () => {
          throw new Error('expected timeout rejection');
        },
        (e) => e,
      );

      await vi.advanceTimersByTimeAsync(60);
      const err = await settled;

      expect(err).toBeInstanceOf(ShamirTimeoutError);
      expect(err.code).toBe('client_timeout');
      expect(err.retryable).toBe(true);
      expect(err.phase).toBe('request');
    } finally {
      vi.useRealTimers();
    }
  });

  it('rejects a hanging connect with a ShamirTimeoutError(phase=connect)', async () => {
    vi.useFakeTimers();
    try {
      // openSocket never resolves → the connect-timeout race must reject.
      const platform: Platform = {
        hmacSha256: () => new Uint8Array(32),
        sha256: () => new Uint8Array(32),
        randomBytes: (n) => new Uint8Array(n),
        timingSafeEqual: (a, b) => a.length === b.length,
        argon2id: async () => new Uint8Array(32),
        openSocket: () => new Promise<Socket>(() => {}), // never resolves
      };

      const attempt = ShamirClient.reconnect(platform, {
        host: '127.0.0.1',
        port: 9999,
        connectTimeoutMs: 40,
        handle: SessionHandle.fromBytes(new Uint8Array(32).fill(0x62)),
        holder: createMacHolderSigner(platform, new Uint8Array(32).fill(0x51)),
        trustedPin: new Uint8Array(32).fill(0x47),
        internalIdentity: new Uint8Array(32).fill(0x63),
      }).then(
        () => {
          throw new Error('expected connect timeout');
        },
        (e) => e,
      );

      await vi.advanceTimersByTimeAsync(50);
      const err = await attempt;

      expect(err).toBeInstanceOf(ShamirTimeoutError);
      expect(err.phase).toBe('connect');
      expect(err.retryable).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });
});


// ─── numeric subscription demux (report 451 §3, lane 3) ────────────────────

const hexToBytes = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

// Frozen lane-1 literals (envelope_tests.rs), re-verified by decoder.
const NUMERIC_EVENT_HEX = '8400000101020203c403010203'; // Event sub1 seq2
const NUMERIC_READY_WIDE_HEX = '83cc000301010202'; // wider marker accepted
const NUMERIC_ROUTING_WIDTH_HEX = '83000301cf002000000000000102cfffffffffffffffff';
const NUMERIC_UNKNOWN_KIND_HEX = '83000501010202'; // refusal

describe('ShamirClient numeric subscription demux (unit, fake WS socket)', () => {
  it('routes a numeric push root by exact sub with typed fields', async () => {
    const { client, socket } = await openSession();

    const received: Array<Record<string, unknown>> = [];
    client.subscriptions.register(1, (ev) => received.push(ev as unknown as Record<string, unknown>));
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_EVENT_HEX)));
    await waitFor(() => received.length === 1, 30_000, 'subscription push');
    expect(received).toHaveLength(1);
    expect(received[0]).toEqual({
      kind: 'event',
      seq: 2,
      data: hexToBytes('010203'),
      gap_at: undefined,
    });
    await client.close();
  });

  it('keeps FIFO across two pending rids and a push before both acks', async () => {
    const { client, socket } = await openSession();

    const events: number[] = [];
    client.subscriptions.register(7, (ev) => events.push(ev.seq as number));
    const first = client.ping();
    const second = client.ping();
    // Push BEFORE both acks; acks resolve out of order (second first). The
    // pending slots are registered synchronously even though the request
    // frames go out on the async send chain.
    socket.pushFrame(numericPushEnvelope('event', 7, 2, { data: hexToBytes('010203') }));
    socket.pushFrame(numericResponseEnvelope(2, encodeDbResponse({ kind: 'shape_stats_reset' })));
    // Gap for sub 7 (seq 100, gap_at 50) — same shape as GAP_HEX.
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes('840001010702640432')));
    socket.pushFrame(numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' })));

    expect(await Promise.all([first, second])).toEqual([
      { kind: 'pong' },
      { kind: 'shape_stats_reset' },
    ]);
    // The two pushes for sub 7 arrived in wire order, interleaved with
    // the rid replies without losing either.
    expect(events).toEqual([2, 100]);
    await client.close();
  });

  it('accepts the routing-width oracle with exact bigint ids', async () => {
    const { client, socket } = await openSession({ requestTimeoutMs: 0 });

    const received: Array<{ seq: unknown }> = [];
    client.subscriptions.register(9007199254740993n, (ev) => received.push({ seq: ev.seq }));
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_ROUTING_WIDTH_HEX)));
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_READY_WIDE_HEX)));
    const barrier = client.ping();
    socket.pushFrame(numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' })));
    await expect(barrier).resolves.toEqual({ kind: 'pong' });

    expect(received).toHaveLength(1);
    expect(received[0].seq).toBe(0xffff_ffff_ffff_ffffn);
    await client.close();
  });

  it('a numeric-looking frame that refuses the strict grammar terminates the client', async () => {
    const { client, socket } = await openSession({ requestTimeoutMs: 0 });

    const pending = client.ping();
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_UNKNOWN_KIND_HEX)));
    await expect(pending).rejects.toMatchObject({ name: 'ShamirDbError' });
    // Terminal: every FUTURE request rejects with the same typed error.
    await expect(client.ping()).rejects.toMatchObject({ name: 'ShamirDbError' });
    await client.close().catch(() => undefined);
  });

  it('routes a role-tagged push interleaved with a pending reply', async () => {
    const { client, socket } = await openSession();

    const events: number[] = [];
    client.subscriptions.register(7, (ev) => events.push(ev.seq as number));
    const pending = client.ping();
    socket.pushFrame(numericPushEnvelope('event', 7, 5, { data: hexToBytes('010203') }));
    socket.pushFrame(numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' })));
    await expect(pending).resolves.toEqual({ kind: 'pong' });
    expect(events).toEqual([5]);
    await client.close();
  });

  it('named-map frames are refused (no named fallback)', async () => {
    for (const named of [
      encode({ rid: 1, res: encodeDbResponse({ kind: 'pong' }) }),
      encode({ push: 'ready', sub: 4, seq: 0 }),
      encode({ sub: 7 }),
    ]) {
      const { client, socket } = await openSession();
      const pending = client.ping();
      socket.pushFrame(named);
      await expect(pending).rejects.toBeInstanceOf(ShamirDbError);
      await expect(client.ping()).rejects.toBeInstanceOf(ShamirDbError);
      await client.close().catch(() => undefined);
    }
  });
});

describe('ShamirClient subscriptions end with the connection', () => {
  const next = (handle: SubscriptionHandle) => handle.next();

  it('a lost connection ends the iteration with the error of pending requests', async () => {
    const { client, socket } = await openSession({ requestTimeoutMs: 0 });
    const handle = new SubscriptionHandle(7, client.subscriptions);
    socket.pushFrame(numericPushEnvelope('event', 7, 1, { data: hexToBytes('01') }));
    const pending = client.ping().then(() => null, (e: unknown) => e);
    await waitFor(() => socket.bodySent.length >= 3, 30_000, 'ping frame');
    await socket.close();
    expect(await pending).toBeInstanceOf(ConnectionLostError);
    // The queued event first, then the loss, then the end.
    expect((await next(handle)).done).toBe(false);
    await expect(next(handle)).rejects.toBeInstanceOf(ConnectionLostError);
    expect((await next(handle)).done).toBe(true);
    // A handle made after the loss does not wait either.
    await expect(next(new SubscriptionHandle(8, client.subscriptions)))
      .rejects.toBeInstanceOf(ConnectionLostError);
  });

  it('wakes a waiting iteration on loss', async () => {
    const { client, socket } = await openSession();
    const waiting = next(new SubscriptionHandle(7, client.subscriptions));
    await socket.close();
    await expect(waiting).rejects.toBeInstanceOf(ConnectionLostError);
  });

  it.each(['close', 'disconnect', 'logout'] as const)('%s by the caller ends it normally', async (how) => {
    const { client } = await openSession({ requestTimeoutMs: 50 });
    const waiting = next(new SubscriptionHandle(7, client.subscriptions));
    await client[how]().catch(() => undefined);
    await expect(waiting).resolves.toMatchObject({ done: true });
  });
});

// ── FK1-D §4: the numeric dictionary execute path (task #2333) ──────────────

/** `main`'s delivered snapshot: alpha=1, beta=2, Inc 0f-byte pattern. */
function deliveredCache(): DictionaryCache {
  const cache = new DictionaryCache();
  cache.applySnapshots([{
    database: 'app',
    repo: 'main',
    incarnation: new Uint8Array([
      0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
      0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    ]),
    watermark: 2n,
    complete: true,
    entries: [[1n, 'alpha'], [2n, 'beta']],
  }]);
  return cache;
}

function incBytes(): Uint8Array {
  return new Uint8Array([
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
  ]);
}

/** One id-keyed row: map1 { bin[LE(id)]: 7 }. */
function idRow(id: bigint): Uint8Array {
  const writer = new WireWriter();
  writer.writeMapHeader(1);
  const width = id <= 0xffn ? 1 : 2;
  const key = new Uint8Array(width);
  let value = id;
  for (let i = 0; i < width; i++) {
    key[i] = Number(value & 0xffn);
    value >>= 8n;
  }
  writer.writeBin(key);
  writer.writeSigned(7n);
  return writer.finish();
}

/**
 * Builds a one-result `BatchResponse` whose rows are the raw id-keyed
 * msgpack BINs the de-intern path consumes. The declared `QueryResult`
 * type is `Record<string, WireValue>[]`, but the runtime contract of the
 * dictionary path admits `Uint8Array` rows (dictionary-records.ts decodes
 * them); the parameter type names that runtime shape.
 */
function batchOf(
  records: Array<Record<string, WireValue> | Uint8Array>,
  alias = 'r',
): BatchResponse {
  return {
    id: 1,
    results: { [alias]: { records: records as Record<string, WireValue>[] } },
    execution_plan: [],
    execution_time_us: 0,
  };
}

describe('numeric dictionary execute path (FK1-D §4)', () => {
  it('prepareDictionaryRequest attaches the scope table and the lowering scope', () => {
    const cache = deliveredCache();
    const req = { op: 'execute', query_version: 4, db: 'app', batch: { id: 1, queries: { i: { insert_into: 'main', values: [{ alpha: 7 }] } } } };
    const prepared = prepareDictionaryRequest(req, cache, (r) => (r as { db?: string }).db);
    expect((prepared.request as { batch: { scopes?: unknown } }).batch.scopes)
      .toEqual([['main', incBytes()]]);
    expect(prepared.ctx?.dictionary?.repo()).toBe('main');
    expect(prepared.ctx?.dictionary?.incarnation()).toEqual(incBytes());
    // Idempotent on the caller's object: the original request is untouched.
    expect((req as { batch: Record<string, unknown> }).batch['scopes']).toBeUndefined();
  });

  it('prepareDictionaryRequest leaves non-execute roots and explicit scopes alone', () => {
    const cache = deliveredCache();
    const ping = { op: 'ping' };
    expect(prepareDictionaryRequest(ping, cache, () => 'app')).toEqual({ request: ping });
    const inc = new Uint8Array(16).fill(9);
    const req = { op: 'execute', db: 'app', batch: { id: 1, scopes: [['main', inc]], queries: { r: { from: 'main' } } } };
    const prepared = prepareDictionaryRequest(req, cache, (r) => (r as { db?: string }).db);
    // The explicit override stays; the cache never replaces it.
    expect((prepared.request as { batch: { scopes: unknown } }).batch.scopes).toEqual([['main', inc]]);
  });

  it('executeWithDictionary pre-touches missing spellings and de-interns reply rows', async () => {
    const cache = deliveredCache();
    const touched: string[][] = [];
    const transport = {
      touch: async (_db: string, repo: string, names: readonly string[]) => {
        touched.push([...names]);
        expect(repo).toBe('main');
        return names.map((_, index) => BigInt(100 + index));
      },
      dump: async () => { throw new Error('dump must not be needed'); },
    };
    const sent: object[] = [];
    const response = await executeWithDictionary(
      cache,
      async (_db, batch) => {
        sent.push(batch);
        // gamma = id 100 (the pre-touch minted it); beta = id 2.
        return batchOf([idRow(100n), idRow(2n)]);
      },
      transport,
      'app',
      { id: 1, queries: { i: { insert_into: 'main', values: [{ gamma: 1 }] } } },
    );
    // Exactly ONE touch with exactly the missing spelling.
    expect(touched).toEqual([['gamma']]);
    expect(sent).toHaveLength(1);
    // Rows map back through the cache to NAMES as keys (public shape) —
    // one row per id-keyed record.
    expect(response.results['r']?.records).toEqual([{ gamma: 7 }, { beta: 7 }]);
    // The touch reply merged into the cache.
    expect(cache.fieldMap('app', 'main')?.getId('gamma')).toBe(100n);
  });

  it('an unknown row id triggers ONE op-60 refresh then resolves', async () => {
    const cache = deliveredCache();
    let dumps = 0;
    const transport = {
      touch: async () => { throw new Error('no touch expected'); },
      dump: async (): Promise<DictionarySnapshot> => {
        dumps++;
        const entries: [bigint, string][] = [[3n, 'delta']];
        return {
          database: 'app', repo: 'main', incarnation: incBytes(),
          watermark: 4n, complete: true, entries,
        };
      },
    };
    const response = await executeWithDictionary(
      cache,
      async () => batchOf([idRow(3n)]),
      transport,
      'app',
      { id: 1, queries: { r: { from: 'main' } } },
    );
    expect(dumps).toBe(1);
    expect(response.results['r']?.records).toEqual([{ delta: 7 }]);
  });

  it('a still-unknown id after the refresh fails closed naming the id', async () => {
    const cache = deliveredCache();
    const transport = {
      touch: async () => { throw new Error('no touch expected'); },
      dump: async (): Promise<DictionarySnapshot> => ({
        database: 'app', repo: 'main', incarnation: incBytes(),
        watermark: 2n, complete: true, entries: [] as [bigint, string][],
      }),
    };
    await expect(executeWithDictionary(
      cache,
      async () => batchOf([idRow(77n)]),
      transport,
      'app',
      { id: 1, queries: { r: { from: 'main' } } },
    )).rejects.toThrow(/field id 77/);
  });

  it('a write into a repo with NO delivered dictionary bootstraps it with ONE op-60 dump', async () => {
    const cache = new DictionaryCache();
    let dumps = 0;
    const touched: string[][] = [];
    const transport = {
      touch: async (_db: string, _repo: string, names: readonly string[]) => {
        touched.push([...names]);
        return names.map(() => 1n);
      },
      dump: async (): Promise<DictionarySnapshot> => {
        dumps++;
        const entries: [bigint, string][] = [];
        return {
          database: 'app', repo: 'main', incarnation: incBytes(),
          watermark: 0n, complete: true, entries,
        };
      },
    };
    let sent = 0;
    await executeWithDictionary(
      cache,
      async () => { sent++; return batchOf([]); },
      transport,
      'app',
      { id: 1, queries: { i: { insert_into: 'main', values: [{ alpha: 1 }] } } },
    );
    expect(dumps).toBe(1);
    expect(touched).toEqual([['alpha']]);
    expect(sent).toBe(1);
    expect(cache.incarnationOf('app', 'main')).toEqual(incBytes());
    expect(cache.fieldMap('app', 'main')?.getId('alpha')).toBe(1n);
  });

  it('a write into a repo with NO delivered dictionary fails closed without a transport or a dump', async () => {
    const cache = new DictionaryCache();
    const send = async () => batchOf([]);
    const batch = { id: 1, queries: { i: { insert_into: 'main', values: [{ alpha: 1 }] } } };
    await expect(executeWithDictionary(cache, send, undefined, 'app', batch))
      .rejects.toThrow(/alpha/);
    const refusing = {
      touch: async () => { throw new Error('no touch expected'); },
      dump: async () => { throw new Error('dump refused by the server'); },
    };
    await expect(executeWithDictionary(cache, send, refusing, 'app', batch))
      .rejects.toThrow(/dump refused by the server/);
  });

  it('wireDictionaryTransport sends the fenced op-61 touch and parses the ids', async () => {
    const sent: object[] = [];
    const transport = wireDictionaryTransport(async (_db, batch) => {
      sent.push(batch);
      // Receipt record 21, kind 61 — members pinned by the shared Rust
      // vector `typed-reply-dictionary-touch-receipt`
      // (`…vectors/numeric_vectors.json`: {0:61, 1:Inc, 2:303, 3:[5]},
      // Inc = 00..0f). The typed-reply-21 envelope record rides the result
      // row; the parser reads the numeric members.
      const receipt = { typedReply: 21, 0: 61, 1: incBytes(), 2: 303, 3: [5] };
      return batchOf([receipt as unknown as Record<string, WireValue>], '_dict_touch');
    });
    const ids = await transport.touch('app', 'main', ['gamma'], incBytes());
    expect(ids).toEqual([5n]);
    // The control batch is ONE op carrying the numeric DTO members:
    // repo, names, Inc fence.
    const batch = (sent[0] as { queries: Record<string, Record<string, unknown>> }).queries['_dict_touch'];
    expect(batch['interner_touch']).toBe('main');
    expect(batch['names']).toEqual(['gamma']);
    expect(batch['incarnation']).toEqual(incBytes());
  });

  it('parseDictionaryReceipt validates the kind-60 bijection and refuses junk', () => {
    const dump = parseDictionaryReceipt({ 0: 60, 1: incBytes(), 2: 2, 3: [[1n, 'alpha'], [2n, 'beta']] }) as { entries: unknown; watermark: bigint };
    expect(dump.watermark).toBe(2n);
    expect(dump.entries).toEqual([[1n, 'alpha'], [2n, 'beta']]);
    expect(() => parseDictionaryReceipt({ 0: 60, 1: incBytes(), 2: 2, 3: [[2n, 'a'], [1n, 'b']] }))
      .toThrow(/strictly ascending/);
    expect(() => parseDictionaryReceipt({ 0: 60, 1: incBytes(), 2: 2, 3: [[1n, 'a'], [2n, 'a']] }))
      .toThrow(/bijection/);
    expect(() => parseDictionaryReceipt({ 0: 62, 1: incBytes(), 2: 2, 3: [] }))
      .toThrow(/60 or 61/);
    expect(() => parseDictionaryReceipt({ 0: 61, 1: incBytes(), 2: 2 }))
      .toThrow(/member 3/);
  });
});

describe('ShamirClient identity and password change', () => {
  it('serverPubKeyPin is the fingerprint and reconnectState keeps the username', async () => {
    const { client } = await openSession({ normalizedUser: 'alice' });
    expect(client.serverPubKeyPin()).toHaveLength(32);
    expect(Array.from(client.serverPubKeyPin())).toEqual(Array.from(client.trustedPin()));
    expect(client.reconnectState().normalizedUser).toBe('alice');
  });

  it('after changePassword the client is closed and says why', async () => {
    const { client, socket } = await openSession({ normalizedUser: 'alice' });
    const changed = client.changePassword(
      'correct horse battery staple',
      'donkey stapler paperclip',
      'keep_active',
    );
    await waitFor(() => socket.bodySent.length >= 3, 30_000, 'challenge request frame');
    pushDbResponse(socket, 1, {
      kind: 'change_password_challenge',
      server_nonce_cp: new Uint8Array(32).fill(2),
      salt: new Uint8Array(16).fill(3),
      kdf_memory_kb: 19456,
      kdf_time: 2,
      kdf_parallelism: 1,
      kdf_argon2_version: 19,
    });
    await waitFor(() => socket.bodySent.length >= 4, 30_000, 'verify request frame');
    pushDbResponse(socket, 2, { kind: 'change_password_ok' });
    await changed;
    await expect(client.ping()).rejects.toThrow(PasswordChangedError);
  });
});
