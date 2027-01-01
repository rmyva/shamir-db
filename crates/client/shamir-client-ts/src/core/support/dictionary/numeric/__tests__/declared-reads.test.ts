/**
 * Reads and subscriptions declare their dictionary: a refusal is learned from
 * once, and ids are never named by another incarnation.
 */

import { describe, expect, it } from 'vitest';
import { DictionaryCache } from '../../dictionary-cache.js';
import { ShamirDbError } from '../../../errors.js';
import { Query } from '../../../../builders/read/query.js';
import { filter } from '../../../../builders/read/filter.js';
import { createNumericExecutor, lowerForWire } from '../executor.js';
import { encodeSubscriptionData } from '../../../wire-dict/adapters/impl/c4k/subscription/data.js';
import { keyedReplyRepos, planBatch } from '../request-plan.js';
import { NumericSession } from '../session.js';
import { SubscriptionHandle } from '../../../../client/subscription-handle.js';
import { SubscriptionRouter } from '../../../../client/subscription-router.js';
import { cacheWith, execute, fakeServer, snapshot } from './fixtures.js';

const other = new Uint8Array(16).fill(9);
const all = execute({ r: Query.from('t').build() });
const row = { rowKind: 'full', value: { entries: [{ key: 1n, value: 'x' }] } };
const reply = (records: unknown[] = []) => ({ kind: 'batch', response: { results: { r: { records } } } });

function scopesOf(req: object, cache: DictionaryCache): [string, number][] {
  const lowered = lowerForWire(cache, req) as unknown as { batch: { scopes?: [string, Uint8Array][] } };
  return (lowered.batch.scopes ?? []).map(([repo, inc]) => [repo, inc[0]!]);
}

/** A server whose live incarnation is filled with `fill`. */
function serverAt(fill: number, names: readonly string[]) {
  const server = fakeServer(names);
  server.dump = async (_db, repo) => {
    server.log.push(`dump ${repo}`);
    return { ...snapshot(names, repo), incarnation: new Uint8Array(16).fill(fill) };
  };
  return server;
}

/** The push decoder of one subscription on `app`. */
function decoderOf(cache: DictionaryCache, options: Record<string, unknown>) {
  const executor = createNumericExecutor({ execute: async () => new Uint8Array() }, cache);
  return executor.subscription('app', { subscribe: [{ table: ['main', 't'] }], ...options });
}

/** Refuses the first send, as the server does for an undeclared or stale read. */
async function refusedOnce(cache: DictionaryCache, server: ReturnType<typeof fakeServer>) {
  const sent: [string, number][][] = [];
  await new NumericSession(cache, server).send(all, async (r) => {
    sent.push(scopesOf(r, cache));
    if (sent.length === 1) {
      throw Object.assign(new ShamirDbError('dictionary_mismatch', 'refused'), { repo: 0 });
    }
    return reply();
  });
  return sent;
}

describe('a read declares its dictionary', () => {
  it('SELECT * without one is refused, learns it and declares it', async () => {
    const server = serverAt(7, ['a']);
    expect(await refusedOnce(new DictionaryCache(), server)).toEqual([[], [['main', 7]]]);
    expect(server.log).toEqual(['dump main']);
  });

  it('SELECT * with a stale one declares the live one', async () => {
    const server = serverAt(9, ['a']);
    expect(await refusedOnce(cacheWith(['a']), server)).toEqual([[['main', 7]], [['main', 9]]]);
  });

  it('a scope the caller wrote is not replaced', async () => {
    const own = execute({ r: Query.from('t').build() }) as { batch: Record<string, unknown> };
    own.batch['scopes'] = [['main', other]];
    let sent = 0;
    await expect(new NumericSession(cacheWith(['a']), fakeServer(['a'])).send(own, async () => {
      sent += 1;
      throw Object.assign(new ShamirDbError('dictionary_mismatch', 'refused'), { repo: 0 });
    })).rejects.toThrow('dictionary_mismatch');
    expect(sent).toBe(1);
  });

  it('every read, write and subscription names its repo', () => {
    const plan = planBatch({
      queries: {
        a: { from: ['r1', 't'] },
        b: { changes_since: 0, repo: 'r2' },
        c: { get_table_schema: 't', repo: 'r3' },
        d: { describe_table: 't', repo: 'r4' },
        e: { call: 'f', repo: 'r5', params: [] },
        f: { subscribe: [{ table: ['r6', 't'] }], deliver: { call: { call: 'f', repo: 'r7' } } },
        g: { batch: { id: 1, queries: { h: { from: ['r8', 't'] } } } },
        i: { list: 'tables', repo: 'r9' },
      },
    });
    expect([...keyedReplyRepos(plan)].sort()).toEqual(['r1', 'r2', 'r3', 'r4', 'r5', 'r6', 'r7', 'r8']);
  });
});

describe('ids of a replaced dictionary', () => {
  it('are never named by the new one', async () => {
    // The declared dictionary lacks id 1; the refresh finds another incarnation.
    const session = new NumericSession(cacheWith([]), serverAt(9, ['wrong']));
    await expect(session.send(all, async () => reply([row]))).rejects.toMatchObject({ code: 'decode' });
  });

  it('of a subscription are not named once the repository was replaced', async () => {
    const cache = cacheWith(['a']);
    const decode = decoderOf(cache, {});
    const data = encodeSubscriptionData({
      variant: 'records', table: 't', op: 'put', key: 'k', value: { entries: [{ key: 1n, value: 'x' }] },
      valuePresent: true, commitVersion: 1n, sourceOrdinal: 0n,
    } as never);
    await expect(decode(data)).resolves.toMatchObject({ value: { a: 'x' } });
    cache.applySnapshots([{ ...snapshot(['b']), incarnation: other }]);
    await expect(decode(data)).rejects.toMatchObject({ code: 'decode' });
  });

  it.each(['records', 'keys'])('a %s subscription retains an unknown closing reason code', async (deliver) => {
    const reason = Uint8Array.from([0x81, 0x03, 0x81, 0x00, 0x81, 0x00, 0xcd, 0xff, 0xff]);
    await expect(decoderOf(cacheWith(['a']), { deliver })(reason))
      .resolves.toEqual({ variant: 'reactive-error', code: 'unknown_fault(65535)' });
  });

  it.each(['records', 'keys'])('a %s subscription accepts the closing reason', async (deliver) => {
    const reason = encodeSubscriptionData({ variant: 'reactive-error', error: { code: 2 } } as never);
    await expect(decoderOf(cacheWith(['a']), { deliver })(reason))
      .resolves.toEqual({ variant: 'reactive-error', code: 'dictionary_mismatch' });
  });
});

describe('a push of the client', () => {
  it('is named by the handle it arrives on', async () => {
    const session = new NumericSession(cacheWith(['a']), fakeServer(['a']));
    const handle = new SubscriptionHandle(
      7n, new SubscriptionRouter(), undefined, undefined,
      session.pushNamer('app', { subscribe: [{ table: ['main', 't'] }] }),
    );
    const data = encodeSubscriptionData({
      variant: 'records', table: 't', op: 'put', key: 'k', value: { entries: [{ key: 1n, value: 'x' }] },
      valuePresent: true, commitVersion: 1n, sourceOrdinal: 0n,
    } as never);
    await expect(handle.nameData({ kind: 'event', data } as never)).resolves.toMatchObject({ value: { a: 'x' } });
    await expect(handle.nameData({ kind: 'ready' } as never)).resolves.toBeUndefined();
  });
});

describe('a word another writer registered', () => {
  it('is learned by one refresh, without write access', async () => {
    const cache = cacheWith([]);
    const server = fakeServer(['age']);
    server.touch = async () => {
      throw new ShamirDbError('access_denied', 'read only');
    };
    const read = execute({ r: Query.from('t').where(filter.eq('age', 1)).build() });
    await new NumericSession(cache, server).send(read, async (_r, absent) => {
      expect(absent.size).toBe(0);
      return reply();
    });
    expect(server.log).toEqual(['dump main']);
    expect(cache.fieldMap('app', 'main')?.getId('age')).toBe(1n);
  });
});

describe('a transaction aborted for its dictionary', () => {
  it('is sent once more with the live one', async () => {
    const cache = cacheWith(['a']);
    const sent: [string, number][][] = [];
    await new NumericSession(cache, serverAt(9, ['a'])).send(all, async (r) => {
      sent.push(scopesOf(r, cache));
      if (sent.length === 1) {
        return { kind: 'batch', response: { results: {}, transaction: {
          status: 'aborted', reason: { code: 'dictionary_mismatch', repo: 0 },
        } } };
      }
      return reply();
    });
    expect(sent).toEqual([[['main', 7]], [['main', 9]]]);
  });

  it('retries an unmarked dictionary abort for a non-call read', async () => {
    const cache = cacheWith(['a']);
    const sent: [string, number][][] = [];
    await new NumericSession(cache, serverAt(9, ['a'])).send(all, async (r) => {
      sent.push(scopesOf(r, cache));
      if (sent.length === 1) {
        return { kind: 'batch', response: { results: {}, transaction: {
          status: 'aborted', reason: 'dictionary_mismatch',
        } } };
      }
      return reply();
    });
    expect(sent).toEqual([[['main', 7]], [['main', 9]]]);
  });
});

describe('the field paths of a refused write', () => {
  const refusal = () => new ShamirDbError('validation', 'refused', [{ code: 'too_long', repo: 0, path: [1n] }]);

  it('are named by the declared dictionary', async () => {
    const session = new NumericSession(cacheWith(['a']), fakeServer(['a']));
    const refused = session.send(all, async () => {
      throw refusal();
    });
    await expect(refused).rejects.toMatchObject({ faults: [{ fields: ['a'] }] });
  });

  it('stay ids once another dictionary is cached', async () => {
    const cache = cacheWith(['a']);
    const error = refusal();
    const refused = new NumericSession(cache, serverAt(9, ['b'])).send(all, async () => {
      cache.applySnapshots([{ ...snapshot(['b']), incarnation: other }]);
      throw error;
    });
    await expect(refused).rejects.toBe(error);
    expect(error.faults[0]!.fields).toBeUndefined();
  });
});
