/**
 * Logout and kick: the shared Rust wire vectors, the client methods over a
 * scripted peer, and what `logout` erases.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';

import { NodePlatform } from '../../../../platform/node.js';
import { canonicalDbRequest, signCanonical } from '../../../protocol/hmac.js';
import { LoggedOutError, ShamirDbError } from '../../../support/errors.js';
import { decodeDbRequest, encodeDbRequest } from '../../../support/wire-dict/root/request.js';
import { decodeDbResponse, encodeDbResponse } from '../../../support/wire-dict/root/response.js';
import { fixture } from '../../../visibility/__tests__/fixture.js';
import { kickSessions, logout } from '../admin.js';

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly { readonly name: string; readonly hex: string }[];

function vector(name: string): Uint8Array {
  const found = vectors.find((v) => v.name === name);
  if (found === undefined) throw new Error(`missing vector ${name}`);
  return Uint8Array.from(found.hex.match(/../g)!.map((pair) => parseInt(pair, 16)));
}

const signer = { hmacTagHex: (): string => '00' };
const proofOf = async (prove: Uint8Array | Promise<Uint8Array>): Promise<number[]> => Array.from(await prove);

describe('session-ending wire frames', () => {
  it('matches the Rust vectors byte for byte', () => {
    const requests: [string, object][] = [
      ['dbrequest-logout-own', logout()],
      ['dbrequest-logout-all', logout(true)],
      ['dbrequest-kick-sessions-all', { ...kickSessions(signer, 'bob'), hmac: null }],
      ['dbrequest-kick-sessions-one', kickSessions(signer, 'alice', 7)],
    ];
    for (const [name, request] of requests) {
      expect(Array.from(encodeDbRequest(request as never)), name).toEqual(Array.from(vector(name)));
      expect((decodeDbRequest(vector(name)) as { op: string }).op).toBe((request as { op: string }).op);
    }
    const legacy = decodeDbResponse(vector('dbresponse-sessions-ended'));
    expect(legacy).toMatchObject({ kind: 'sessions_ended', count: 2, user: null });
    const appended = { kind: 'sessions_ended', count: 2, user: 'alice' };
    expect(decodeDbResponse(encodeDbResponse(appended as never))).toMatchObject(appended);
  });
});

describe('ShamirClient.logout', () => {
  it('sends the choice, resolves the count and erases the session secrets', async () => {
    const f = await fixture(0, 'ipc');
    const state = f.client.reconnectState();
    const probe = new Uint8Array(8);
    const before = await proofOf(state.holder.prove(probe));
    const pending = f.client.logout({ otherSessions: true });
    expect(await f.nextRequest()).toStrictEqual({ op: 'logout', other_sessions: true });
    f.respond({ kind: 'sessions_ended', count: 3, user: null });
    expect(await pending).toBe(3);

    expect(Array.from(f.client.sessionId())).toEqual(new Array(32).fill(0));
    expect(Array.from(state.handle.bytes())).toEqual(new Array(32).fill(0));
    expect(await proofOf(state.holder.prove(probe))).not.toEqual(before);
    await expect(f.client.ping()).rejects.toBeInstanceOf(LoggedOutError);
  });

  it('erases the secrets even when the server does not confirm', async () => {
    const f = await fixture(0, 'ipc');
    const pending = f.client.logout();
    expect(await f.nextRequest()).toStrictEqual({ op: 'logout', other_sessions: false });
    f.respondNumeric({ kind: 'error', code: 'access_denied' });
    await expect(pending).rejects.toBeInstanceOf(ShamirDbError);
    expect(Array.from(f.client.sessionId())).toEqual(new Array(32).fill(0));
    await expect(f.client.ping()).rejects.toBeInstanceOf(LoggedOutError);
  });
});

describe('ShamirClient.kickSessions', () => {
  it('signs the request with the session key', async () => {
    const f = await fixture(0, 'ipc');
    try {
      const pending = f.client.kickSessions('bob', 9n);
      const sent = await f.nextRequest();
      const canonical = canonicalDbRequest({ op: 'kick_sessions', user: 'bob', session: 9n });
      expect(sent).toMatchObject({ op: 'kick_sessions', user: 'bob' });
      expect(BigInt(sent.session as number | bigint)).toBe(9n);
      expect(sent.hmac).toBe(signCanonical(NodePlatform, f.client.sessionId(), canonical));
      f.respond({ kind: 'sessions_ended', count: 1, user: 'bob' });
      expect(await pending).toBe(1);
    } finally {
      await f.client.close();
    }
  });
});

describe('ShamirClient.close', () => {
  it('ends the session unless a resume was prepared', async () => {
    // The fixture takes the reconnect state, so its client only closes.
    const kept = await fixture(0, 'ipc');
    await kept.client.close();
    expect(kept.requests).toEqual([]);

    const own = await fixture(0, 'ipc');
    (own.client as unknown as { _endsOnClose: boolean })._endsOnClose = true;
    const closing = own.client.close();
    expect(await own.nextRequest()).toStrictEqual({ op: 'logout', other_sessions: false });
    own.respond({ kind: 'sessions_ended', count: 1, user: null });
    await closing;
  });
});

describe('ShamirClient keepalive', () => {
  it('pings while quiet and can be switched off', async () => {
    // The schedule reads the monotonic clock: it has to be faked as well.
    vi.useFakeTimers({
      toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'Date', 'performance'],
    });
    const f = await fixture(0, 'ipc');
    try {
      f.client.setKeepalive(1000);
      await vi.advanceTimersByTimeAsync(1000);
      expect(await f.nextRequest()).toStrictEqual({ op: 'ping' });
      f.respond({ kind: 'pong' });
      f.client.setKeepalive(null);
      await vi.advanceTimersByTimeAsync(5000);
      expect(f.requests.filter((r) => r['op'] === 'ping')).toHaveLength(1);
    } finally {
      await f.client.close();
      vi.useRealTimers();
    }
  });
});
