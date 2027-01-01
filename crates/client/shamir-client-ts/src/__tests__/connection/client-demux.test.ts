/**
 * Unit tests for ShamirClient rid-demux (M3).
 *
 * Tests the multiplexed request/response model:
 *   - responses may arrive in any order (keyed by rid)
 *   - per-rid error frames reject only the matching request
 *   - rid-less frames go to onUnroutedFrame without breaking pending
 *   - socket close rejects all pending requests
 *
 * Boots a real ShamirClient through the reconnect flow over the scripted
 * fake session peer (`openFakeSessionClient`, real crypto) — no live server
 * required. Requests travel the claim→sign→send chain asynchronously, so
 * tests wait for the request proof frames before pushing replies.
 */

import { describe, it, expect } from 'vitest';
import { encodeDbResponse } from '../../core/support/wire-dict/root/response.js';
import {
  numericErrorEnvelope,
  numericPushEnvelope,
  numericResponseEnvelope,
} from '../../core/support/wire-dict/__tests__/numeric-envelope.js';
import {
  openFakeSessionClient,
  waitFor,
  type FakePeerSocket,
} from './session-wire/session-peer.js';
import { SubscriptionHandle } from '../../core/client/subscription-handle.js';
import type { ServerSessionFrame } from '../../session-wire/session.js';

// ─── helpers ─────────────────────────────────────────────────────────────────

/** The proof request frames sent AFTER the two reconnect handshake frames. */
function requestFrames(socket: FakePeerSocket) {
  return socket.bodySent.slice(2);
}

/** Wait until at least `n` request frames are on the wire. */
async function awaitRequests(socket: FakePeerSocket, n: number): Promise<void> {
  await waitFor(() => requestFrames(socket).length >= n, 30_000, `${n} request frame(s)`);
}

// ─── tests ────────────────────────────────────────────────────────────────────

describe('ShamirClient rid-demux (unit)', () => {
  /**
   * (a) Two concurrent requests; responses arrive in REVERSE order (rid=2 first,
   *     then rid=1). Both promises must resolve with the correct response bodies.
   */
  it('concurrent requests resolve with correct bodies when responses arrive out of order', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    // Start two requests concurrently — neither awaited yet.
    const p1 = client.ping(); // will be rid=1 (nextRequestId starts at 1)
    const p2 = client.ping(); // will be rid=2

    // Wait for the async claim→sign→send chain to put both frames on the wire.
    await awaitRequests(socket, 2);

    // Push rid=2 response first (reverse order).
    socket.pushFrame(numericResponseEnvelope(2, encodeDbResponse({ kind: 'pong' })));
    // Then rid=1.
    socket.pushFrame(numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' })));

    const [r1, r2] = await Promise.all([p1, p2]);
    expect(r1).toEqual({ kind: 'pong' });
    expect(r2).toEqual({ kind: 'pong' });
    await client.close();
  });

  /**
   * Verify that out-of-order responses carry through even when response bodies differ.
   */
  it('out-of-order responses carry distinct payloads to the correct callers', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const p1 = client.ping(); // rid=1
    const p2 = client.ping(); // rid=2

    await awaitRequests(socket, 2);

    // Deliver rid=2 with payload A and rid=1 with payload B.
    socket.pushFrame(numericResponseEnvelope(2, encodeDbResponse({ kind: 'shape_stats_reset' })));
    socket.pushFrame(numericResponseEnvelope(1, encodeDbResponse({ kind: 'change_password_ok' })));

    const [r1, r2] = await Promise.all([p1, p2]);
    // r1 came from rid=1 → payload B (sent last but destined for p1)
    expect((r1 as { kind: string }).kind).toBe('change_password_ok');
    expect((r2 as { kind: string }).kind).toBe('shape_stats_reset');
    await client.close();
  });

  /**
   * (b) Error frame with rid rejects only the matching pending request; the
   *     other concurrent request continues and resolves normally.
   */
  it('error frame with rid rejects only that request; sibling request still resolves', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const p1 = client.ping(); // rid=1
    const p2 = client.ping(); // rid=2

    await awaitRequests(socket, 2);

    // rid=1 gets a protocol error.
    socket.pushFrame(numericErrorEnvelope(1, 'not authorised'));
    // rid=2 gets a normal response.
    socket.pushFrame(numericResponseEnvelope(2, encodeDbResponse({ kind: 'pong' })));

    await expect(p1).rejects.toThrow('protocol error: not?authorised');
    await expect(p2).resolves.toEqual({ kind: 'pong' });
    await client.close();
  });

  /**
   * (c) A frame without rid calls onUnroutedFrame and does not disturb any
   *     pending requests.
   */
  it('frame without rid calls onUnroutedFrame and does not affect pending requests', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const unrouted: ServerSessionFrame[] = [];
    client.onUnroutedFrame = (f) => unrouted.push(f);

    const p1 = client.ping(); // rid=1

    await awaitRequests(socket, 1);

    // A response frame without a rid is unroutable but valid.
    const res = encodeDbResponse({ kind: 'pong' });
    socket.pushFrame(numericResponseEnvelope(undefined, res));

    // Now resolve the actual request.
    socket.pushFrame(numericResponseEnvelope(1, res));

    await expect(p1).resolves.toEqual({ kind: 'pong' });
    expect(unrouted).toHaveLength(1);
    const got = unrouted[0];
    if (got === undefined || got.kind !== 'response') throw new Error('expected a response frame');
    expect(got.frame.requestId).toBeUndefined();
    expect(got.frame.res).toEqual(res);
    await client.close();
  });

  /**
   * (d) Socket close rejects all pending requests (with the framer's clean
   *     close error, since the fake peer closes without an error).
   */
  it('socket close rejects all pending requests with the close error', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const p1 = client.ping(); // rid=1
    const p2 = client.ping(); // rid=2

    await awaitRequests(socket, 2);

    await socket.close();

    await expect(p1).rejects.toThrow('connection closed cleanly');
    await expect(p2).rejects.toThrow('connection closed cleanly');
  });

  /**
   * Sending after socket close rejects immediately (the send chain hits the
   * closed socket).
   */
  it('send after socket close rejects immediately', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    await socket.close();

    await expect(client.ping()).rejects.toThrow('connection closed cleanly');
  });

  /**
   * Fatal (rid-less) error frame rejects ALL pending requests and stops the loop.
   */
  it('fatal protocol error (no rid) rejects all pending requests', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const p1 = client.ping(); // rid=1
    const p2 = client.ping(); // rid=2

    await awaitRequests(socket, 2);

    socket.pushFrame(numericErrorEnvelope(undefined, 'server fatal: shutting down'));

    await expect(p1).rejects.toThrow('protocol error: server?fatal??shutting?down');
    await expect(p2).rejects.toThrow('protocol error: server?fatal??shutting?down');
    await client.close().catch(() => undefined);
  });

  /**
   * DB-layer error (`kind: "error"` in the inner DbResponse) rejects only
   * the matching request with the db error message.
   */
  it('db-layer error in inner DbResponse rejects only that request with a typed db error', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const p1 = client.ping();

    await awaitRequests(socket, 1);

    // Numeric WireFault (FK1 §15): a real code, message-less on the wire.
    socket.pushFrame(
      numericResponseEnvelope(1, encodeDbResponse({
        kind: 'error',
        code: 'unknown_field_id',
      })),
    );

    await expect(p1).rejects.toThrow('db error [unknown_field_id]: Unknown field id');
    await client.close();
  });

  // Old code put the server's text into the error message as it came.
  it('a hostile envelope code is cut to a code and cleaned', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const p1 = client.ping();
    await awaitRequests(socket, 1);

    const hostile = 'bad\u001b[2J\n' + 'x'.repeat(200);
    socket.pushFrame(numericErrorEnvelope(1, hostile));

    const error = await p1.catch((e: Error) => e) as Error & { code?: string };
    const cleaned = `bad??2J?${'x'.repeat(56)}`;
    expect(error.message).toBe(`protocol error: ${cleaned}`);
    expect(error.code).toBe(cleaned);
    await client.close();
  });

  /**
   * Boundaries of the envelope error-word cut (`printableServerCode`, cap 64):
   * exactly the cap passes whole, one byte above is cut, the empty word stays
   * empty, and a known envelope code keeps its retryable classification.
   */
  it('envelope error word at the cap, above it, empty, and a known code', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const pCap = client.ping(); // rid=1
    await awaitRequests(socket, 1);
    socket.pushFrame(numericErrorEnvelope(1, 'y'.repeat(64)));
    const cap = await pCap.catch((e: Error) => e) as Error & { retryable?: boolean };
    expect(cap.message).toBe(`protocol error: ${'y'.repeat(64)}`);
    expect(cap.retryable).toBe(false);

    const pOver = client.ping(); // rid=2
    await awaitRequests(socket, 2);
    socket.pushFrame(numericErrorEnvelope(2, 'z'.repeat(65)));
    const over = await pOver.catch((e: Error) => e) as Error & { code?: string };
    expect((over as { code?: string }).code).toBe('z'.repeat(64));

    const pEmpty = client.ping(); // rid=3
    await awaitRequests(socket, 3);
    socket.pushFrame(numericErrorEnvelope(3, ''));
    const empty = await pEmpty.catch((e: Error) => e) as Error & { code?: string };
    expect(empty.message).toBe('protocol error: ');
    expect((empty as { code?: string }).code).toBe('');

    const pKnown = client.ping(); // rid=4
    await awaitRequests(socket, 4);
    socket.pushFrame(numericErrorEnvelope(4, 'rate_limited'));
    const known = await pKnown.catch((e: Error) => e) as Error & { retryable?: boolean };
    expect(known.message).toBe('protocol error: rate_limited');
    expect(known.retryable).toBe(true);
    await client.close();
  });

  // Old code let a throwing observer escape the reader loop; the loop runs
  // `void`-ed, so its rejection would crash the Node process.
  it('a throwing onUnroutedFrame does not end the reader', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 5000 });
    let observerCalled = 0;
    client.onUnroutedFrame = () => {
      observerCalled += 1;
      throw new Error('observer bug');
    };

    const res = encodeDbResponse({ kind: 'pong' });
    socket.pushFrame(numericResponseEnvelope(undefined, res));

    const p1 = client.ping();
    await awaitRequests(socket, 1);
    socket.pushFrame(numericResponseEnvelope(1, res));

    await expect(p1).resolves.toEqual({ kind: 'pong' });
    expect(observerCalled).toBe(1);
    await client.close();
  });

  /**
   * A response frame whose `res` body cannot be decoded (not a numeric
   * msgpack map) rejects only its own request (`settle` catches the decode
   * throw and rejects the waiter); the reader loop must survive, so the next
   * request still resolves.
   */
  it('an undecodable reply body rejects only its request and the reader survives', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    const p1 = client.ping(); // rid=1
    await awaitRequests(socket, 1);

    // Valid envelope, `res` is a msgpack string: not keyed by numeric field
    // ids, so `decodeDbReply` throws before any shape classification.
    socket.pushFrame(numericResponseEnvelope(1, new Uint8Array([0xa1, 0x61])));

    const error = await p1.catch((e: Error) => e) as Error;
    expect(error.message).toMatch(/not keyed by numeric field ids/);

    const p2 = client.ping(); // rid=2
    await awaitRequests(socket, 2);
    socket.pushFrame(numericResponseEnvelope(2, encodeDbResponse({ kind: 'pong' })));
    await expect(p2).resolves.toEqual({ kind: 'pong' });
    await client.close();
  });

  // Old code let a throwing subscription handler escape the reader loop, the
  // same way as the observer above: the push route of the read loop invoked
  // the handler directly, so its rejection ended the reading and the pending
  // request was never settled.
  it('a throwing push handler does not end the reader', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 5000 });
    let handlerCalled = 0;
    client.subscriptions.register(1, () => {
      handlerCalled += 1;
      throw new Error('handler bug');
    });

    const res = encodeDbResponse({ kind: 'pong' });
    const p1 = client.ping();
    await awaitRequests(socket, 1);
    socket.pushFrame(
      numericPushEnvelope('event', 1, 0, { data: new Uint8Array([1, 2, 3]) }),
    );
    socket.pushFrame(numericResponseEnvelope(1, res));

    await expect(p1).resolves.toEqual({ kind: 'pong' });
    expect(handlerCalled).toBe(1);
    client.subscriptions.unregister(1);
    await client.close();
  });

  // The 1025th DISTINCT early terminal (`closed` with no handler yet) cannot
  // be retained by the router's bounded reservation budget: `route` returns
  // false, and the actual channel read loop treats that as terminal — the
  // connection tears down and the pending subscription waiter is rejected.
  it('the 1025th distinct early terminal ends the connection and rejects the pending subscription waiter', async () => {
    const { client, socket } = await openFakeSessionClient({ requestTimeoutMs: 0 });

    // A registered subscription with a pending reader — the waiter that must
    // be woken when the connection is lost.
    const handle = new SubscriptionHandle(0, client.subscriptions);
    const pending = handle.next();
    await waitFor(() => client.subscriptions.has(0), 30_000, 'handle registration');

    // 1025 distinct unregistered sub ids, each getting an early `closed`
    // terminal. The first 1024 fit the reservation budget; the 1025th does
    // not, and the reader loop must fail the channel.
    for (let sub = 1; sub <= 1025; sub += 1) {
      socket.pushFrame(numericPushEnvelope('closed', sub, 1));
    }

    await expect(pending).rejects.toThrow('terminal reservation budget exhausted before registration');
    expect(socket.closed).toBe(true);

    // A late reader — a handle registered AFTER the loss — is detached as it
    // registers and its first `next()` rejects with the same loss.
    const late = new SubscriptionHandle(0, client.subscriptions);
    await expect(late.next()).rejects.toThrow('terminal reservation budget exhausted before registration');
    await client.close().catch(() => undefined);
  });
});
