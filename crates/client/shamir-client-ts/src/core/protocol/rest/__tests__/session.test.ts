/**
 * `RestSession` over a fake connection and `fetch`: one fresh nonce per
 * request, the typed refusals, and a lost reply that is never resent.
 */

import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import { describe, expect, it } from 'vitest';

import { RestSession, type RestSessionHost } from '../session.js';
import type { RestFetch } from '../client.js';
import { RequestChannel, type ChannelSession } from '../../../client/api/channel.js';
import type { SubscriptionRouter } from '../../../client/subscription-router.js';
import { MacHolderSigner } from '../../../../session-wire/credential.js';
import { DictionaryCache } from '../../../support/dictionary/dictionary-cache.js';
import { encodeDbResponse } from '../../../support/wire-dict/root/response.js';
import type { WsFramer } from '../../framing.js';
import type { Platform } from '../../../support/platform.js';
import {
  RestConfigError,
  RestNotSentError,
  RestUnknownOutcomeError,
  ShamirDbError,
} from '../../../support/errors.js';

const PLATFORM = {
  hmacSha256: (key: Uint8Array, data: Uint8Array) => createHmac('sha256', key).update(data).digest(),
  sha256: (data: Uint8Array) => createHash('sha256').update(data).digest(),
  randomBytes: (n: number) => new Uint8Array(randomBytes(n)),
  timingSafeEqual: (a: Uint8Array, b: Uint8Array) => timingSafeEqual(a, b),
} as unknown as Platform;

const AUTHORITY = 'localhost:8443';

function fakeHost(log: object[], refuseNonce = false): RestSessionHost {
  let issued = 0;
  return {
    platform: PLATFORM,
    holder: new MacHolderSigner(PLATFORM, new Uint8Array(32).fill(1)),
    async control(request) {
      log.push(request);
      const op = (request as { op: string }).op;
      if (op === 'open_rest_session') {
        return {
          kind: 'rest_session_opened',
          handle: new Uint8Array(32).fill(2),
          generation: 0,
          generation_nonce: new Uint8Array(32).fill(3),
          certificate_sha256: new Uint8Array(32).fill(4),
          expires_at_ns: 5n,
        };
      }
      if (refuseNonce) return { kind: 'error', code: 'server_busy' };
      issued += 1;
      return { kind: 'rest_nonces_issued', nonces: new Uint8Array(32).fill(issued), ttl_ms: 30_000 };
    },
    async carry(request, transport) {
      const reply = await transport(new TextEncoder().encode((request as { op: string }).op));
      return { kind: 'pong', bytes: reply };
    },
  };
}

function replying(sent: Array<Record<string, string> | undefined>): RestFetch {
  return async (_url, init) => {
    sent.push(init.headers);
    return { status: 200, arrayBuffer: async () => new Uint8Array([9]).buffer };
  };
}

describe('a batch carried over REST', () => {
  it('has its results under the aliases of the request', async () => {
    const framer = {
      recv: () => new Promise<Uint8Array>(() => {}),
      send: () => {},
      close: async () => {},
    } as unknown as WsFramer;
    const channel = new RequestChannel(
      PLATFORM,
      framer,
      {} as ChannelSession,
      {} as SubscriptionRouter,
      new DictionaryCache(),
      0,
      async () => { throw new Error('no dictionary work expected'); },
      () => {},
    );
    const reply = await channel.carry(
      { op: 'execute', query_version: 1, db: 'app', batch: { id: 'mine', queries: { read: { from: 'users' } } } },
      async () => encodeDbResponse({
        kind: 'batch',
        response: { id: 0, results: { 0: { records: [] } }, execution_plan: [], execution_time_us: 0 },
      } as never),
    );
    const response = reply['response'] as { id: unknown; results: Record<string, unknown> };
    expect(response.id).toBe('mine');
    expect(Object.keys(response.results)).toEqual(['read']);
  });
});

describe('RestSession', () => {
  it('takes a fresh nonce for every request', async () => {
    const log: object[] = [];
    const sent: Array<Record<string, string> | undefined> = [];
    const rest = await RestSession.open(fakeHost(log), AUTHORITY, { fetch: replying(sent) });
    expect(rest.expiresAtNs).toBe(5n);
    await rest.request({ op: 'ping' });
    await rest.request({ op: 'ping' });
    expect(log.map((request) => (request as { op: string }).op)).toEqual([
      'open_rest_session',
      'issue_rest_nonces',
      'issue_rest_nonces',
    ]);
    expect(sent[0]!['X-Shamir-Rest-Nonce']).not.toBe(sent[1]!['X-Shamir-Rest-Nonce']);
  });

  it('takes the request deadline of its connection', async () => {
    const hung: RestFetch = (_url, init) => new Promise((_, reject) => {
      init.signal?.addEventListener('abort', () => reject(new Error('aborted')));
    });
    const host = { ...fakeHost([]), requestTimeoutMs: 20 };
    const rest = await RestSession.open(host, AUTHORITY, { fetch: hung });
    await expect(rest.request({ op: 'ping' })).rejects.toBeInstanceOf(RestUnknownOutcomeError);
  }, 5_000);

  it('refuses a non-canonical authority before asking the server', async () => {
    const log: object[] = [];
    await expect(RestSession.open(fakeHost(log), 'https://host')).rejects.toBeInstanceOf(RestConfigError);
    expect(log).toEqual([]);
  });

  it('reports a lost reply as unknown and does not resend', async () => {
    let calls = 0;
    const lost: RestFetch = async () => {
      calls += 1;
      throw new Error('socket hang up');
    };
    const rest = await RestSession.open(fakeHost([]), AUTHORITY, { fetch: lost });
    await expect(rest.request({ op: 'ping' })).rejects.toBeInstanceOf(RestUnknownOutcomeError);
    expect(calls).toBe(1);
  });

  it('passes on a connection that never carried the request', async () => {
    const unreachable: RestFetch = async () => {
      throw new RestNotSentError('refused');
    };
    const rest = await RestSession.open(fakeHost([]), AUTHORITY, { fetch: unreachable });
    await expect(rest.request({ op: 'ping' })).rejects.toBeInstanceOf(RestNotSentError);
  });

  it('surfaces a refused nonce as the server error and sends nothing', async () => {
    const sent: Array<Record<string, string> | undefined> = [];
    const rest = await RestSession.open(fakeHost([], true), AUTHORITY, { fetch: replying(sent) });
    await expect(rest.request({ op: 'ping' })).rejects.toBeInstanceOf(ShamirDbError);
    expect(sent).toEqual([]);
  });
});
