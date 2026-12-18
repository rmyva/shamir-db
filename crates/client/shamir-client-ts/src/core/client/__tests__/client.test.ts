/**
 * Unit tests for ShamirClient — covers the two audit-fix areas in
 * `client.ts` (audit 2026-07-06 §1.2):
 *
 *   1. The `execute` / `tx_begin` / `tx_execute` request envelopes must
 *      carry `query_version: CURRENT_QUERY_LANG_VERSION` (was a hardcoded
 *      stale `1` while the client already emits v2-only wire features).
 *   2. `ShamirClient.resume()` must read `server_query_version` from the
 *      resume_ok response and propagate it into the new client (was always
 *      silently downgraded to `0`).
 *
 * No live server, no real crypto. Drives `resume()` against a fake WS
 * socket so we get a real `ShamirClient` instance with a working readLoop,
 * then captures the bytes the client sends for `execute`/`txBegin`/
 * `txExecute` and decodes the inner DbRequest to assert on `query_version`.
 *
 * resume_ok wire shape (positional msgpack ARRAY — mirrors
 * `crates/server/shamir-server/src/connection/wire.rs:ResumeOkWire`, emitted via
 * `rmp_serde::to_vec`):
 *   [0]: session_id (bytes, 32)
 *   [1]: expires_at_ns (u64)
 *   [2]: resumption_ticket (bytes; empty when none)
 *   [3]: resumption_expires_at_ns (u64; 0 when none)
 *   [4]: server_query_version (u8; 0 when none)
 */

import { describe, it, expect, afterEach, vi } from 'vitest';
import { encode } from '../../protocol/framing.js';
import { decodeDbRequest } from '../../support/wire-dict/root/request.js';
import { encodeDbResponse } from '../../support/wire-dict/root/response.js';
import { ShamirDbError, ShamirTimeoutError } from '../../support/errors.js';
import { ShamirClient } from '../client.js';
import { decodeRequestEnvelope } from '../../support/wire-dict/adapters/impl/c4d/session-envelope.js';
import {
  numericPushEnvelope,
  numericPushEnvelopeFromPayload,
  numericResponseEnvelope,
} from '../../support/wire-dict/__tests__/numeric-envelope.js';
import type { ResumeOptions } from '../../types/index.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../protocol/scram.js';
import type { Socket, Platform } from '../../support/platform.js';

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

// ─── FakeSocket ─────────────────────────────────────────────────────────────
//
// Mirrors protocol.test.ts's FakeSocket but with DEFERRED frame delivery:
// frames pushed BEFORE a message handler is registered are buffered and
// flushed the instant `onMessage` is called (i.e. when the WsFramer is
// constructed inside resume()/connect()). This eliminates the race where a
// test pushes a server response before the framer exists.

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  private messageHandler: (_data: Uint8Array) => void = () => {};
  closeHandler: (_err?: Error) => void = () => {};
  /** Frames pushed before onMessage(); flushed on registration. */
  private pending: Uint8Array[] = [];
  /** True once a real handler has been registered via onMessage(). */
  private _handlerRegistered = false;
  private _closed = false;

  send(data: Uint8Array): void {
    if (this._closed) throw new Error('connection closed');
    this.sent.push(data);
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.messageHandler = h;
    this._handlerRegistered = true;
    // Flush any frames pushed before we registered.
    const queued = this.pending;
    this.pending = [];
    for (const f of queued) this.messageHandler(f);
  }
  onClose(h: (err?: Error) => void): void {
    this.closeHandler = h;
  }
  close(): Promise<void> {
    this._closed = true;
    this.closeHandler();
    return Promise.resolve();
  }

  /** Push a length-prefixed frame as if received from the server. */
  pushFrame(body: Uint8Array): void {
    const buf = new Uint8Array(4 + body.length);
    const len = body.length >>> 0;
    buf[0] = (len >>> 24) & 0xff;
    buf[1] = (len >>> 16) & 0xff;
    buf[2] = (len >>> 8) & 0xff;
    buf[3] = len & 0xff;
    buf.set(body, 4);
    // Deliver now if a handler is registered, else buffer for onMessage().
    if (this._handlerRegistered) {
      this.messageHandler(buf);
    } else {
      this.pending.push(buf);
    }
  }
}

/**
 * Build a Platform whose openSocket returns (and captures) a FakeSocket.
 * The socket is also returned so the test can push frames / inspect sends.
 */
function platformWithSocket(): { platform: Platform; socket: FakeSocket } {
  const socket = new FakeSocket();
  const platform: Platform = {
    hmacSha256: () => new Uint8Array(32),
    sha256: () => new Uint8Array(32),
    randomBytes: (n) => {
      const out = new Uint8Array(n);
      for (let i = 0; i < n; i++) out[i] = (i * 31 + 7) & 0xff;
      return out;
    },
    timingSafeEqual: (a, b) => a.length === b.length,
    // Not used by resume(); stub for type completeness.
    argon2id: async () => new Uint8Array(32),
    openSocket: async () => socket,
  };
  return { platform, socket };
}

function makeResumeOpts(): ResumeOptions {
  return {
    host: '127.0.0.1',
    port: 9999,
    ticket: new Uint8Array([1, 2, 3, 4]),
    serverPubKey: new Uint8Array(32).fill(0xab),
  };
}

/**
 * Build a resume_ok frame body as the positional msgpack ARRAY the server
 * actually sends (`rmp_serde::to_vec(&ResumeOkWire)` — a plain struct with no
 * `#[serde(rename_all)]` serialises as a positional array in declaration
 * order, NOT a named map). Mirrors how protocol.test.ts mocks `auth_ok`.
 * `serverQueryVersion` controls the advertised version (defaults to 2).
 */
function resumeOkFrame(opts?: { serverQueryVersion?: number }): Uint8Array {
  return encode([
    new Uint8Array(32).fill(0x01),
    BigInt('1830000000000000000'),
    new Uint8Array([10, 20, 30, 40]),
    BigInt('9999999999999999999'),
    opts?.serverQueryVersion ?? 2,
  ]);
}

/**
 * Decode the LAST frame on `socket.sent` as a request envelope and return
 * the inner DbRequest (the `req` field is itself msgpack bytes).
 *
 * `socket.sent` holds the raw bytes passed to `Socket.send()`, which (per
 * WsFramer.send) is the 4-byte length prefix + the msgpack envelope body.
 * We strip the prefix, decode the positional request envelope, then decode
 * the inner `req` bytes (msgpack bytes of the DbRequest).
 */
function decodeLastRequest(socket: FakeSocket): Record<string, unknown> {
  const frame = socket.sent[socket.sent.length - 1];
  // Strip the 4-byte big-endian length prefix that WsFramer.send prepends.
  const envelopeBytes = frame.subarray(4);
  const outer = decodeRequestEnvelope(envelopeBytes);
  return decodeDbRequest(outer.req) as unknown as Record<string, unknown>;
}

/**
 * Push a fake server response for the given rid. The readLoop routes by rid
 * and decodes `res` (msgpack bytes) as the DbResponse.
 */
function pushDbResponse(
  socket: FakeSocket,
  rid: number,
  dbResponse: Record<string, unknown>,
): void {
  socket.pushFrame(numericResponseEnvelope(rid, encodeDbResponse(dbResponse as never)));
}

// ─── tests ──────────────────────────────────────────────────────────────────

describe('ShamirClient.resume (unit, fake WS socket)', () => {
  it('propagates server_query_version from resume_ok into the new client', async () => {
    const { platform, socket } = platformWithSocket();
    // Push BEFORE awaiting resume(); the FakeSocket buffers until the framer
    // registers its onMessage handler inside resume().
    socket.pushFrame(resumeOkFrame({ serverQueryVersion: 4 }));

    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);

    expect(client.serverQueryVersion()).toBe(4);
  });

  it('preserves an unsupported server query version without client-side negotiation gating', async () => {
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(resumeOkFrame({ serverQueryVersion: 3 }));
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);
    expect(client.serverQueryVersion()).toBe(3);
  });

  it('preserves the default version when server_query_version is omitted', async () => {
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(encode([
      new Uint8Array(32).fill(0x07),
      BigInt('1830000000000000000'),
    ]));
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);
    expect(client.serverQueryVersion()).toBe(0);
  });
});

describe('ShamirClient request envelopes carry CURRENT_QUERY_LANG_VERSION', () => {
  /**
   * Resume a client (v2 server) to obtain a real instance with a working
   * readLoop, then exercise the request path under test.
   */
  async function resumeV2Client(): Promise<{
    client: ShamirClient;
    socket: FakeSocket;
  }> {
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(resumeOkFrame({ serverQueryVersion: 4 }));
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);
    return { client, socket };
  }

  it('execute() sends query_version = CURRENT_QUERY_LANG_VERSION (not the stale 1)', async () => {
    const { client, socket } = await resumeV2Client();
    // Push the response that execute() expects BEFORE the call — rids start
    // at 1, and execute() resolves on DbResponse::Batch. By now the framer's
    // handler is registered so pushFrame delivers immediately.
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

    const req = decodeLastRequest(socket);
    expect(req['op']).toBe('execute');
    expect(req['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    // Sanity: assert against the constant, not a magic number, so the test
    // does not silently go stale if the constant changes. AND assert it is
    // not the old hardcoded 1.
    expect(req['query_version']).not.toBe(1);
  });

  it('txBegin() sends query_version = CURRENT_QUERY_LANG_VERSION (not the stale 1)', async () => {
    const { client, socket } = await resumeV2Client();
    pushDbResponse(socket, 1, {
      kind: 'tx_opened',
      tx_handle: 42,
      snapshot_version: 7,
      isolation: 'snapshot',
    });

    await client.txBegin('mydb', 'main');

    const req = decodeLastRequest(socket);
    expect(req['op']).toBe('tx_begin');
    expect(req['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    expect(req['query_version']).not.toBe(1);
  });

  it('txCommit opts into v3 and rejects missing committed visibility', async () => {
    const { client, socket } = await resumeV2Client();
    const pending = client.txCommit('mydb', 7);
    expect(decodeLastRequest(socket)['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    pushDbResponse(socket, 1, {
      kind: 'tx_committed',
      transaction: { tx_id: 7, status: 'committed', materialized: true },
    });
    await expect(pending).rejects.toThrow('malformed transaction visibility metadata');
  });

  it('txCommit preserves pending, WAL warnings and lossless prefix positions', async () => {
    const { client, socket } = await resumeV2Client();
    const pending = client.txCommit('mydb', 7);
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
    const { client, socket } = await resumeV2Client();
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

    const req = decodeLastRequest(socket);
    expect(req['op']).toBe('tx_execute');
    expect(req['query_version']).toBe(CURRENT_QUERY_LANG_VERSION);
    expect(req['query_version']).not.toBe(1);
  });
});

// ─── Finding 2.1: typed error surface (ShamirDbError) ────────────────────────

describe('ShamirClient — typed DbResponse::Error surface (Finding 2.1)', () => {
  async function resumeV2Client(): Promise<{
    client: ShamirClient;
    socket: FakeSocket;
  }> {
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(resumeOkFrame({ serverQueryVersion: 4 }));
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);
    return { client, socket };
  }

  it('rejects with a typed ShamirDbError carrying code + retryable=false for a fatal code', async () => {
    const { client, socket } = await resumeV2Client();
    // Server returns DbResponse::Error { kind:"error", code, message }.
    pushDbResponse(socket, 1, {
      kind: 'error',
      code: 'validation',
      message: 'unknown alias',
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
    // Message continuity: still carries the [code]: message form.
    expect(err.message).toContain('[validation]');
    expect(err.message).toContain('unknown alias');
  });

  it('preserves invalid_request field detail from the DB error envelope', async () => {
    const { client, socket } = await resumeV2Client();
    pushDbResponse(socket, 1, { kind: 'error', code: 'invalid_request', message: "field 'index_visibility': invalid value" });
    const err = await client.execute('mydb', { id: 1, queries: {} }).then(() => null, (e) => e);
    expect(err).toMatchObject({ code: 'invalid_request', detail: "field 'index_visibility': invalid value" });
  });

  it('classifies transient codes as retryable=true', async () => {
    const { client, socket } = await resumeV2Client();
    pushDbResponse(socket, 1, {
      kind: 'error',
      code: 'tx_conflict',
      message: 'write-write conflict',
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

  it('preserves txCommit aborted WAL admission reason across the wire', async () => {
    const { client, socket } = await resumeV2Client();
    const pending = client.txCommit('mydb', 7);
    pushDbResponse(socket, 1, {
      kind: 'tx_committed',
      // Numeric WireFault on the wire: code 19 = wal_retention_exceeded.
      transaction: { tx_id: 7, status: 'aborted', reason: { code: 19 }, materialized: false },
    });
    await expect(pending).resolves.toMatchObject({
      status: 'aborted',
      reason: 'wal_retention_exceeded',
      materialized: false,
    });
  });

  it('classifies wal_retention_exceeded as retryable=true (S5c-X)', async () => {
    const { client, socket } = await resumeV2Client();
    // Commit admission refused while the retained sealed WAL exceeds
    // `durability.wal_retention_max_bytes` under `refuse_writes`; the
    // refusal clears by itself once the drainer truncates the WAL.
    pushDbResponse(socket, 1, {
      kind: 'error',
      code: 'wal_retention_exceeded',
      message: 'commit refused: retained sealed WAL exceeds limit',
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

// ─── Finding 2.2: request / connect timeouts ─────────────────────────────────

describe('ShamirClient — request/connect timeouts (Finding 2.2)', () => {
  it('rejects a never-answered request with a retryable ShamirTimeoutError', async () => {
    vi.useFakeTimers();
    try {
      const { platform, socket } = platformWithSocket();
      socket.pushFrame(resumeOkFrame({ serverQueryVersion: 4 }));
      const client = await ShamirClient.resume(platform, {
        ...makeResumeOpts(),
        requestTimeoutMs: 50,
      });
      openedClients.push(client);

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

      const attempt = ShamirClient.resume(platform, {
        ...makeResumeOpts(),
        connectTimeoutMs: 40,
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
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(resumeOkFrame());
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);

    const received: Array<Record<string, unknown>> = [];
    client.subscriptions.register(1, (ev) => received.push(ev as unknown as Record<string, unknown>));
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_EVENT_HEX)));
    await new Promise((r) => setTimeout(r, 10));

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
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(resumeOkFrame());
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);

    const events: number[] = [];
    client.subscriptions.register(7, (ev) => events.push(ev.seq as number));
    const first = client.ping();
    const second = client.ping();
    // Push BEFORE both acks; acks resolve out of order (second first).
    socket.pushFrame(numericPushEnvelope('event', 7, 2, { data: hexToBytes('010203') }));
    socket.pushFrame(numericResponseEnvelope(2, encodeDbResponse({ kind: 'api_token_revoked' })));
    // Gap for sub 7 (seq 100, gap_at 50) — same shape as GAP_HEX.
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes('840001010702640432')));
    socket.pushFrame(numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' })));

    expect(await Promise.all([first, second])).toEqual([
      { kind: 'pong' },
      { kind: 'api_token_revoked' },
    ]);
    await new Promise((r) => setTimeout(r, 10));
    // The two pushes for sub 7 arrived in wire order, interleaved with
    // the rid replies without losing either.
    expect(events).toEqual([2, 100]);
    await client.close();
  });

  it('accepts the routing-width oracle with exact bigint ids', async () => {
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(resumeOkFrame());
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);

    const received: Array<{ seq: unknown }> = [];
    client.subscriptions.register(9007199254740993n, (ev) => received.push({ seq: ev.seq }));
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_ROUTING_WIDTH_HEX)));
    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_READY_WIDE_HEX)));
    await new Promise((r) => setTimeout(r, 10));

    expect(received).toHaveLength(1);
    expect(received[0].seq).toBe(0xffff_ffff_ffff_ffffn);
    await client.close();
  });

  it('a numeric-looking frame that refuses the strict grammar terminates the client', async () => {
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(resumeOkFrame());
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);

    socket.pushFrame(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_UNKNOWN_KIND_HEX)));
    await new Promise((r) => setTimeout(r, 10));
    // Terminal: every FUTURE request rejects with the same typed error.
    await expect(client.ping()).rejects.toMatchObject({ name: 'ShamirDbError' });
    await client.close().catch(() => undefined);
  });

  it('routes a role-tagged push interleaved with a pending reply', async () => {
    const { platform, socket } = platformWithSocket();
    socket.pushFrame(resumeOkFrame());
    const client = await ShamirClient.resume(platform, makeResumeOpts());
    openedClients.push(client);

    const events: number[] = [];
    client.subscriptions.register(7, (ev) => events.push(ev.seq as number));
    const pending = client.ping();
    socket.pushFrame(numericPushEnvelope('event', 7, 5, { data: hexToBytes('010203') }));
    socket.pushFrame(numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' })));
    await expect(pending).resolves.toEqual({ kind: 'pong' });
    await new Promise((r) => setTimeout(r, 10));
    expect(events).toEqual([5]);
    await client.close();
  });

  it('named-map frames are refused (no named fallback)', async () => {
    for (const named of [
      encode({ rid: 1, res: encodeDbResponse({ kind: 'pong' }) }),
      encode({ push: 'ready', sub: 4, seq: 0 }),
      encode({ sub: 7 }),
    ]) {
      const { platform, socket } = platformWithSocket();
      socket.pushFrame(resumeOkFrame());
      const client = await ShamirClient.resume(platform, makeResumeOpts());
      openedClients.push(client);
      const pending = client.ping();
      socket.pushFrame(named);
      await expect(pending).rejects.toBeInstanceOf(ShamirDbError);
      await expect(client.ping()).rejects.toBeInstanceOf(ShamirDbError);
      await client.close().catch(() => undefined);
    }
  });
});
