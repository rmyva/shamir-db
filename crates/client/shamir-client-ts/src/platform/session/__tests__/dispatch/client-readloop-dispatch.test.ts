/**
 * Hostile-input tests for the client's response dispatch: the readLoop in
 * `core/client/client.ts` is the point where a real ShamirClient takes a
 * peer frame. The client is obtained through the real integration entry
 * point `ShamirClient.reconnect` (via `openFakeSessionClient`) over a fake
 * WS peer. Seeds come only from the new session frame codecs
 * (`[1, rid, bin res]` / `[2, rid, str]`). Oracles: a damaged frame yields a
 * typed outcome for every pending request, never a hang, never a partial
 * message; a fresh valid peer still succeeds.
 */

import { describe, expect, it, afterEach } from 'vitest';
import { encode, decode } from '../../../../core/protocol/framing.js';
import { ShamirClient } from '../../../../core/client/client.js';
import { ShamirDbError, ShamirTimeoutError } from '../../../../core/support/errors.js';
import { encodeDbResponse } from '../../../../core/support/wire-dict/root/response.js';
import { decodeDbReply } from '../../../../core/support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { decodeSessionResponseFrame } from '../../../../session-wire/session.js';
import {
  numericErrorEnvelope,
  numericResponseEnvelope,
} from '../../../../core/support/wire-dict/__tests__/numeric-envelope.js';
import {
  FakePeerSocket,
  openFakeSessionClient,
} from '../../../../__tests__/connection/session-wire/session-peer.js';
import {
  assertTyped,
  byteMutants,
  countMutants,
  assertCountCorpus,
  failCase,
  isLibraryRefusal,
  outcome,
  prefixMutants,
  randomMutants,
  withDiagnostics,
  type Outcome,
} from './harness.js';

const openedClients: ShamirClient[] = [];
afterEach(async () => {
  while (openedClients.length > 0) {
    const c = openedClients.pop()!;
    try {
      await c.close();
    } catch {
      /* already closed */
    }
  }
});

/**
 * Boot a real client through the reconnect flow over a scripted fake peer
 * (real crypto), with the shared helper.
 */
async function clientWithValidPeer(
  requestTimeoutMs = 250,
): Promise<{ client: ShamirClient; socket: FakePeerSocket }> {
  const session = await openFakeSessionClient({ requestTimeoutMs });
  openedClients.push(session.client);
  return { client: session.client, socket: session.socket };
}

/** Producer seed: `shape_stats_reset` is numeric DbResponse root 13. */
function responseSeed(): Uint8Array {
  return numericResponseEnvelope(1, encodeDbResponse({ kind: 'shape_stats_reset' }));
}

/**
 * Producer fallback reply for the SAME pending `rid: 1`, deliberately
 * distinguishable from the seed's nested `res` via the valid unit root
 * `change_password_ok` (numeric DbResponse root 21).
 */
function fallbackReply(): Uint8Array {
  return numericResponseEnvelope(1, encodeDbResponse({ kind: 'change_password_ok' }));
}

/** Deep value equality without throwing (for oracle control flow). */
function sameValue(a: unknown, b: unknown): boolean {
  try {
    expect(a).toEqual(b);
    return true;
  } catch {
    return false;
  }
}

/** Proper TypeScript guard for a caller response value before `encode`. */
function assertCallerRecord(
  label: string,
  bytes: Uint8Array,
  value: unknown,
  offset?: number,
  byte?: number,
): Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    failCase(label, bytes, `caller response is not a record: ${String(value)}`, offset, byte);
  }
  const rec = value as Record<string, unknown>;
  if (!('kind' in rec)) {
    failCase(label, bytes, 'caller response lacks a `kind` field', offset, byte);
  }
  return rec;
}

/**
 * The caller-level oracle with TWO DISTINCT producer-made replies: the clean
 * seed (`rid=1,res=shape_stats_reset`) and a distinguishable valid fallback
 * (`rid=1,res=change_password_ok`). During byte mutations the
 * mutated frame is delivered and then the fallback: a returned value equal
 * to the mutant's own nested `res` (and differing from BOTH the fallback and
 * the seed) means the mutant frame was ROUTED; the fallback value means the
 * frame was UNROUTED; ANY equality with the seed reply is a FAILURE — a
 * malformed outer envelope must never be silently hidden behind the seed.
 * A rejected request is a refusal ONLY when it is a typed non-timeout Error;
 * `ShamirTimeoutError` ALWAYS fails the case — the caller's own budget must
 * never stand in for a peer refusal.
 */
function classifyOutcome(
  label: string,
  bytes: Uint8Array,
  o: Outcome,
  seedValue: Record<string, unknown>,
  fallbackValue: Record<string, unknown>,
  mutValue: unknown,
  offset?: number,
  byte?: number,
):
  | { kind: 'accepted'; value: Record<string, unknown> }
  | { kind: 'unrouted'; value: Record<string, unknown> }
  | { kind: 'refused' } {
  if (o.kind === 'resolved') {
    const rec = assertCallerRecord(label, bytes, o.value, offset, byte);
    // Stable nested result: survives a round-trip through the framing codec.
    expect(decode(encode({ ...rec }))).toEqual(rec);
    if (mutValue !== undefined && sameValue(rec, mutValue)) {
      // Routed: equals the mutant's nested `res` only when it differs from
      // BOTH the fallback and the seed reply.
      if (sameValue(rec, fallbackValue)) {
        failCase(label, bytes, 'routed value equals the fallback reply', offset, byte);
      }
      if (sameValue(rec, seedValue)) {
        failCase(label, bytes, 'mutant frame silently resolved as the seed reply', offset, byte);
      }
      return { kind: 'accepted', value: rec };
    }
    if (sameValue(rec, seedValue)) {
      // Any resolved equality with the seed reply is a failure: a mutated
      // or random outer envelope must never come back as the clean seed.
      failCase(label, bytes, 'caller value equals the seed reply (silent pass-through)', offset, byte);
    }
    if (sameValue(rec, fallbackValue)) {
      return { kind: 'unrouted', value: rec };
    }
    failCase(label, bytes, 'caller value matches neither mutant res, fallback, nor (forbidden) seed', offset, byte);
  }
  if (o.kind === 'hang') failCase(label, bytes, 'hang', offset, byte);
  if (o.error instanceof ShamirTimeoutError) {
    failCase(label, bytes, 'caller timeout: budget must never stand in for a refusal', offset, byte);
  }
  assertTyped(label, bytes, o.error, offset, byte);
  return { kind: 'refused' };
}

/** The decoded opaque `res` bytes of a role-1 session response frame. */
function nestedRes(bytes: Uint8Array): Uint8Array {
  return decodeSessionResponseFrame(bytes).res;
}

describe('client readLoop dispatch under hostile peer frames', () => {
  const seed = responseSeed();

  it('control: fresh fake peer routes the seed reply, not the fallback', async () => {
    const { client, socket } = await clientWithValidPeer();
    const seedRes = assertCallerRecord('seed', seed, decodeDbReply(nestedRes(seed)));
    const fallbackRes = assertCallerRecord('fallback', fallbackReply(), decodeDbReply(nestedRes(fallbackReply())));
    expect(sameValue(seedRes, fallbackRes)).toBe(false);
    const pending = client.ping();
    socket.pushFrame(seed);
    // Caller-level oracle: the caller sees the DECODED NESTED `res`, never
    // the whole `{rid, res}` envelope — and it is the SEED that routed: the
    // exact shape_stats_reset value, with no extra property, and the fallback frame
    // was never even delivered.
    await expect(pending).resolves.toEqual(seedRes);
    const routed = (await pending) as Record<string, unknown>;
    expect('via' in routed).toBe(false);
    await client.close();
  });

  it('every single-byte replacement of the response frame ends typed for the caller', async () => {
    const seedBytes = responseSeed();
    const seedRes = assertCallerRecord('seed', seedBytes, decodeDbReply(nestedRes(seedBytes)));
    const fallbackBytes = fallbackReply();
    const fallbackRes = assertCallerRecord('fallback', fallbackBytes, decodeDbReply(nestedRes(fallbackBytes)));
    expect(sameValue(seedRes, fallbackRes)).toBe(false);
    const mutants = byteMutants(seedBytes);
    // Source trace: DB_RESPONSE_IDS maps shape_stats_reset to unit root 13;
    // its nested `res` is the final byte 0d. Stamping that byte 00 produces
    // the valid, distinct Pong root 0, so at least this mutation must route.
    const seedResBytes = nestedRes(seedBytes);
    expect(seedResBytes[seedResBytes.length - 1]).toBe(0x0d);
    const pongMutation = mutants.find((m) => m.offset === seedBytes.length - 1 && m.byte === 0x00);
    expect(pongMutation).toBeDefined();
    expect(nestedRes(pongMutation!.bytes)).toEqual(Uint8Array.of(0x00));
    expect(decodeDbReply(nestedRes(pongMutation!.bytes))).toEqual({ kind: 'pong' });
    // The valid fallback root 21 was confirmed against DB_RESPONSE_IDS and
    // the bridge's bare-unit reply projection (`change_password_ok`).
    expect(fallbackRes).toEqual({ kind: 'change_password_ok' });
    let cases = 0;
    let categorized = 0;
    let routed = 0;
    let unrouted = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes, m.offset, m.byte);
      // Mutated frame FIRST, then the distinguishable fallback reply: a
      // one-byte mutation may legitimately change `rid` and leave the
      // request unrouted (client.ts:345-346 silently drops it). The caller
      // then settles on THIS fallback instead of waiting out its budget —
      // a caller timeout is never an allowed pass, and an equality with the
      // seed reply is a hard failure inside classifyOutcome.
      socket.pushFrame(m.bytes);
      socket.pushFrame(fallbackBytes);
      const o = await pending;
      let mutValue: unknown;
      try {
        mutValue = decodeDbReply(nestedRes(m.bytes));
      } catch {
        mutValue = undefined;
      }
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, fallbackRes, mutValue, m.offset, m.byte);
      if (m.offset === seedBytes.length - 1 && m.byte === 0x00) expect(c.kind).toBe('accepted');
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (c.kind === 'refused') {
          refused++;
        } else if (c.kind === 'accepted') {
          // Routed: value equals the mutant's decoded nested `res`, differs
          // from BOTH the fallback and the seed reply, and survives a stable
          // codec round-trip.
          routed++;
        } else {
          // Unrouted mutant: the caller got the distinct change_password_ok
          // fallback reply, not a partial mutant, not the seed, and not a timeout.
          unrouted++;
        }
      });
      await client.close();
      categorized++;
      cases++;
    }
    expect(routed + unrouted + refused).toBe(categorized);
    expect(routed).toBeGreaterThan(0);
    expect(cases).toBe(categorized);
  });

  it('empty and proper prefixes end typed (framer close, no partial delivery, no caller timeout)', async () => {
    const seedBytes = responseSeed();
    const mutants = prefixMutants(seedBytes);
    let cases = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes);
      socket.pushFrame(m.bytes);
      const o = await pending;
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        if (o.kind === 'rejected') {
          // A truncated frame kills the framer: every pending request must
          // reject typed — a caller timeout here would be a masquerade.
          if (o.error instanceof ShamirTimeoutError) {
            failCase(m.name, m.bytes, 'caller timeout masquerading as refusal', m.offset);
          }
          assertTyped(m.name, m.bytes, o.error, m.offset);
          refused++;
        } else {
          throw new Error(`HANG ${m.name}: unexpected ${o.kind}`);
        }
      });
      await client.close();
      cases++;
    }
    expect(refused).toBe(mutants.length);
    expect(cases).toBe(mutants.length);
  });

  it('msgpack header count rewrites of the response envelope end typed', async () => {
    const seedBytes = responseSeed();
    const seedRes = assertCallerRecord('seed', seedBytes, decodeDbReply(nestedRes(seedBytes)));
    const fallbackBytes = fallbackReply();
    const fallbackRes = assertCallerRecord('fallback', fallbackBytes, decodeDbReply(nestedRes(fallbackBytes)));
    expect(sameValue(seedRes, fallbackRes)).toBe(false);
    const mutants = countMutants(seedBytes);
    assertCountCorpus(seedBytes, mutants, 3);
    let cases = 0;
    let unrouted = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes, m.offset, m.byte);
      // Mutated outer envelope FIRST, then the distinct fallback: a
      // widened/garbage count may change the decoded `rid` and leave the
      // request unrouted; the caller then settles on the fallback — never
      // on a caller timeout, and NEVER on the seed reply (a mutated outer
      // envelope resolving to the seed value is a hard failure below).
      socket.pushFrame(m.bytes);
      socket.pushFrame(fallbackBytes);
      const o = await pending;
      let mutValue: unknown;
      try {
        mutValue = decodeDbReply(nestedRes(m.bytes));
      } catch {
        mutValue = undefined;
      }
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, fallbackRes, mutValue, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        // A widened/garbage count must break the envelope decode (typed
        // refusal) or resolve EXACTLY the fallback (legitimate unrouted).
        // Routing a count mutant as a VALID response would be a protocol
        // hole, and a seed-value resolution would be a silent pass-through.
        if (c.kind === 'refused') {
          refused++;
        } else if (c.kind === 'unrouted') {
          unrouted++;
        } else {
          failCase(m.name, m.bytes, 'count mutant routed as a valid response', m.offset, m.byte);
        }
      });
      await client.close();
      cases++;
    }
    expect(refused + unrouted).toBe(mutants.length);
    expect(cases).toBe(mutants.length);
  });

  it('64 pseudo-random byte strings end typed for the caller', async () => {
    const seedBytes = responseSeed();
    const seedRes = assertCallerRecord('seed', seedBytes, decodeDbReply(nestedRes(seedBytes)));
    const fallbackBytes = fallbackReply();
    const fallbackRes = assertCallerRecord('fallback', fallbackBytes, decodeDbReply(nestedRes(fallbackBytes)));
    expect(sameValue(seedRes, fallbackRes)).toBe(false);
    const mutants = randomMutants(seedBytes, 64, 0x7b3aa5);
    let cases = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes);
      // Random bytes, then the distinct fallback: the caller must settle on
      // EXACTLY the fallback value (unrouted) or a typed refusal — anything
      // else (seed equality included) is a failure inside classifyOutcome.
      socket.pushFrame(m.bytes);
      socket.pushFrame(fallbackBytes);
      const o = await pending;
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, fallbackRes, undefined);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        if (c.kind === 'refused') {
          refused++;
        } else if (c.kind === 'unrouted') {
          // Exactly the fallback: already enforced by classifyOutcome.
        } else {
          failCase(m.name, m.bytes, 'random frame routed as a valid response', m.offset);
        }
      });
      await client.close();
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(refused).toBeGreaterThan(0);
  });

  // On the numeric bridge every successful DbResponse decodes with a string
  // `kind`, so a no-kind response premise is not meaningful here.
  it('control: unknown numeric response rid leaves the ping pending for rid 1', async () => {
    const { client, socket } = await clientWithValidPeer();
    const pending = client.ping();
    socket.pushFrame(numericResponseEnvelope(99, encodeDbResponse({ kind: 'shape_stats_reset' })));
    socket.pushFrame(numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' })));
    // Unknown rid carries a different valid body; only the matching-rid Pong
    // is the public result, proving the unknown response was ignored.
    await expect(pending).resolves.toEqual({ kind: 'pong' });
    await client.close();
  });

  it('fatal rid-less error frame rejects pending typed and stops the loop', async () => {
    const { client, socket } = await clientWithValidPeer();
    const pending = outcome(() => client.ping(), 'fatal-error-frame');
    socket.pushFrame(numericErrorEnvelope(undefined, 'peer went away'));
    const o = await pending;
    expect(o.kind).toBe('rejected');
    assertTyped('fatal-error-frame', responseSeed(), (o as { error: unknown }).error);
    await client.close();
  });

  /**
   * A frame whose body is msgpack nil must settle the pending request as a
   * typed rejection (not RangeError/TypeError, not a raw library decode
   * throw) and stop the read loop cleanly — never a hang via an unhandled
   * rejection outside the parse try/catch.
   */
  async function null_frame_rejects_pending_typed_and_stops_the_loop(): Promise<void> {
    const { client, socket } = await clientWithValidPeer(60_000);
    const frame = encode(null);
    const pending = client.ping();
    // Own 2s race that RESOLVES to the 'hang' marker instead of throwing,
    // so the oracle assertion below (not the harness) is the failure.
    // The ping rejection handler keeps the pending promise handled.
    const timer = new Promise<'hang'>((resolve) => {
      const t = setTimeout(() => resolve('hang'), 2000);
      (t as { unref?: () => void }).unref?.();
    });
    socket.pushFrame(frame);
    const settled = await Promise.race([
      pending.then(
        () => ({ kind: 'resolved' }) as { kind: 'resolved' },
        (error: unknown) => ({ kind: 'rejected', error }) as { kind: 'rejected'; error: unknown },
      ),
      timer,
    ]);
    await client.close();
    // Typed-outcome oracle: the request must settle as a REJECTION, and the
    // error must be a module-typed Error that is NOT a RangeError/TypeError.
    // 'hang' fails the contract, and so does a bare 'resolved'.
    if (settled === 'hang') {
      failCase('null_frame', frame, 'hang: pending request never settled', 0);
    }
    if (settled.kind !== 'rejected') {
      failCase('null_frame', frame, `expected typed rejection, got ${settled.kind}`, 0);
    }
    // Strict module-typed oracle: a library refusal (DecodeError / DataView
    // RangeError from @msgpack/msgpack) must NOT count as passing — the
    // loop must reject with its own typed Error, not a raw decode throw.
    if (isLibraryRefusal(settled.error)) {
      failCase('null_frame', frame, `library refusal is not a typed module outcome: ${String(settled.error)}`, 0);
    }
    assertTyped('null_frame', frame, settled.error, 0);
  }

  /**
   * Regression: after a nil outer frame the client must be TERMINAL, not
   * merely quiet. A NEW request issued BEFORE closing (requestTimeoutMs=0, so
   * no per-request timeout exists) must reject IMMEDIATELY with the SAME
   * typed ShamirDbError the first request saw — never a hang, never a
   * timeout, never a fresh unrelated error.
   */
  it('nil outer frame is terminal: a new request rejects immediately with the same typed error', async () => {
    const { client, socket } = await clientWithValidPeer(0);
    const frame = encode(null);
    const first = client.ping();
    socket.pushFrame(frame);
    const firstErr: unknown = await first.then(
      () => { throw new Error('FAIL first request resolved after a nil outer frame'); },
      (error: unknown) => error,
    );
    assertTyped('terminal_first', frame, firstErr, 0);
    expect(firstErr).toBeInstanceOf(ShamirDbError);
    // Terminal oracle: the fatal refusal must ALREADY have closed the
    // underlying socket exactly once (the read loop's own fatal close),
    // before any explicit client close below.
    expect(socket.closeCount).toBe(1);
    // NEW request on the now-terminal client, timeouts DISABLED.
    const second = client.ping();
    const secondSettled = await Promise.race([
      second.then(
        () => ({ kind: 'resolved' }) as { kind: 'resolved' },
        (error: unknown) => ({ kind: 'rejected', error }) as { kind: 'rejected'; error: unknown },
      ),
      new Promise<'hang'>((resolve) => {
        const t = setTimeout(() => resolve('hang'), 500);
        (t as { unref?: () => void }).unref?.();
      }),
    ]);
    if (secondSettled === 'hang') {
      failCase('terminal_second', frame, 'hang: a NEW request after a fatal frame must reject immediately', 0);
    }
    if (secondSettled.kind !== 'rejected') {
      failCase('terminal_second', frame, `second request ${secondSettled.kind} on a terminal client`, 0);
    }
    // SAME terminal error object, typed ShamirDbError, never a timeout.
    expect(secondSettled.error).toBe(firstErr);
    expect(secondSettled.error).toBeInstanceOf(ShamirDbError);
    expect(secondSettled.error).not.toBeInstanceOf(ShamirTimeoutError);
    await client.close();
  });

  it('null frame rejects pending typed and stops the loop', async () => {
    await null_frame_rejects_pending_typed_and_stops_the_loop();
  });

  /**
   * A binary outer frame (msgpack `bin` decodes to a Uint8Array — an
   * ArrayBuffer view) is as non-map a fatal protocol violation as null: the
   * pending request must reject typed (ShamirDbError, never a library decode
   * refusal, never a hang or an unrouted drop).
   */
  it('binary outer frame rejects pending typed', async () => {
    const { client, socket } = await clientWithValidPeer(60_000);
    const frame = encode(new Uint8Array([1, 2, 3, 4]));
    const pending = outcome(() => client.ping(), 'binary_outer_frame', 2000, frame);
    socket.pushFrame(frame);
    const o = await pending;
    if (o.kind !== 'rejected') {
      failCase('binary_outer_frame', frame, `expected typed rejection, got ${o.kind}`, 0);
    }
    const err = (o as { error: unknown }).error;
    if (isLibraryRefusal(err)) {
      failCase('binary_outer_frame', frame, `library refusal is not a typed module outcome: ${String(err)}`, 0);
    }
    assertTyped('binary_outer_frame', frame, err, 0);
    expect(err).toBeInstanceOf(ShamirDbError);
    // Fatal-refusal close oracle: the read loop's fatal refusal closes the
    // underlying socket exactly once, BEFORE the explicit client close.
    expect(socket.closeCount).toBe(1);
    await client.close();
  });

});
