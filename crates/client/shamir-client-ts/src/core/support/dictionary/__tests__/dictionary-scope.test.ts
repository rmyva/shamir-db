/**
 * Deep scope preparation of the dictionary execute path (field-id-wire.md
 * §A member 13 / §B.6, lane fkts30): the `[repo, Inc]` scope table covers
 * EVERY field/row-bearing repo of the batch at ANY depth — nested
 * `batch` / `for_each` bodies included — in first-encounter order, and a
 * multi-repo batch lowers each op through the scope of the repo its own
 * table reference addresses. A nested-only batch (top level has only
 * sub-batch / for-each entries) still gets the scope table at the OUTER
 * batch and the `RepoDictionaryScope` lowering context, so nested inserts
 * never refuse with "requires a dictionary scope".
 */

import { describe, expect, it } from 'vitest';

import { DictionaryCache } from '../dictionary-cache.js';
import { executeWithDictionary, prepareDictionaryRequest } from '../dictionary-execute.js';
import { lowerDbRequest } from '../../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';

import type { BatchResponse } from '../../../types/write/batch.js';
import type { WireValue } from '../../../types/write/write.js';

const INC_MAIN = new Uint8Array([
  0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
  0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
]);
const INC_HOT = new Uint8Array(16).fill(9);

/** `main` delivers alpha=1, beta=2; `hot` delivers zeta=5 (only there). */
function twoRepoCache(): DictionaryCache {
  const cache = new DictionaryCache();
  cache.applySnapshots([
    {
      database: 'app', repo: 'main', incarnation: INC_MAIN,
      watermark: 2n, complete: true, entries: [[1n, 'alpha'], [2n, 'beta']],
    },
    {
      database: 'app', repo: 'hot', incarnation: INC_HOT,
      watermark: 1n, complete: true, entries: [[5n, 'zeta']],
    },
  ]);
  return cache;
}

function prepare(batch: object) {
  const req = { op: 'execute', query_version: 5, db: 'app', batch };
  return prepareDictionaryRequest(req, twoRepoCache(), (r) => (r as { db?: string }).db);
}

/** Row BIN hex of the lowered insert op under `alias`' numeric slot. */
function rowHexOf(lowered: Record<string, unknown>, slot: string): string {
  const batch = (lowered as { batch: { queries: Record<string, { op: Record<string, unknown> }> } }).batch;
  const rows = batch.queries[slot]?.op['records_idmsgpack'] as Uint8Array[];
  return [...rows[0] as Uint8Array].map((b) => b.toString(16).padStart(2, '0')).join('');
}

/** One id-keyed row map {bin[id]: 7} for the de-intern reply path. */
function idRow(id: bigint): Uint8Array {
  return new Uint8Array([0x81, 0xc4, 0x01, Number(id), 0x07]);
}

describe('deep scope preparation (§A member 13 / §B.6)', () => {
  it('a two-repo batch attaches every delivered repo in first-encounter order', () => {
    const prepared = prepare({
      id: 1,
      queries: {
        a: { insert_into: ['main', 't'], values: [{ alpha: 7 }] },
        b: { insert_into: ['hot', 't'], values: [{ zeta: 1 }] },
      },
    });
    expect((prepared.request as { batch: { scopes?: unknown } }).batch.scopes)
      .toEqual([['main', INC_MAIN], ['hot', INC_HOT]]);
    // The multi-repo context: dictionary stays the FIRST repo's scope and
    // `dictionaries` carries every delivered repo in scope order.
    expect(prepared.ctx?.dictionary?.repo()).toBe('main');
    expect([...(prepared.ctx?.dictionaries?.keys() ?? [])]).toEqual(['main', 'hot']);
  });

  it('each repo’s insert rows lower through their OWN repo’s map', () => {
    const prepared = prepare({
      id: 1,
      queries: {
        a: { insert_into: ['main', 't'], values: [{ alpha: 7 }] },
        b: { insert_into: ['hot', 't'], values: [{ zeta: 1 }] },
      },
    });
    // `zeta` is delivered ONLY in `hot` — the lowering would fail closed
    // against `main`; it must succeed through `hot`'s scope.
    const lowered = lowerDbRequest(prepared.request as { op: string }, prepared.ctx) as Record<string, unknown>;
    expect(rowHexOf(lowered, '0')).toBe('81c4010107'); // {bin[alpha=1]: 7}
    expect(rowHexOf(lowered, '1')).toBe('81c4010501'); // {bin[zeta=5]: 1}
  });

  it('a nested-only batch gets the scope table at the OUTER batch and a context', () => {
    // Top level: one SubBatchOp and one ForEachOp — extractRepoOf alone
    // would collect NO repo; the deep walk finds `main` in both bodies.
    const prepared = prepare({
      id: 1,
      queries: {
        s: {
          batch: { id: 2, queries: { inner: { insert_into: 'main', values: [{ alpha: 1 }] } } },
        },
        f: {
          over: 'r',
          bind_row: 'row',
          for_each: { id: 3, queries: { w: { insert_into: 'main', values: [{ alpha: 2 }] } } },
        },
      },
    });
    expect((prepared.request as { batch: { scopes?: unknown } }).batch.scopes)
      .toEqual([['main', INC_MAIN]]);
    expect(prepared.ctx?.dictionary?.repo()).toBe('main');
    // The whole request LOWERS: the nested inserts resolve through the
    // inherited scope instead of refusing ("requires a dictionary scope").
    const lowered = lowerDbRequest(prepared.request as { op: string }, prepared.ctx) as unknown as {
      batch: { queries: Record<string, { op: Record<string, unknown> }> };
    };
    const sub = lowered.batch.queries['0']?.op as Record<string, unknown>;
    expect(sub['variant']).toBe('batch');
    const innerOp = ((sub['batch'] as Record<string, unknown>)['queries'] as Record<string, { op: Record<string, unknown> }>)['0']?.op;
    expect(Array.isArray(innerOp?.['records_idmsgpack'])).toBe(true);
    const loop = lowered.batch.queries['1']?.op as Record<string, unknown>;
    expect(loop['variant']).toBe('for_each');
    const loopOp = ((loop['batch'] as Record<string, unknown>)['queries'] as Record<string, { op: Record<string, unknown> }>)['0']?.op;
    expect(Array.isArray(loopOp?.['records_idmsgpack'])).toBe(true);
  });

  it('a batch whose ONLY data op sits in a for_each body is walked', async () => {
    const cache = twoRepoCache();
    const touched: Array<[string, string[]]> = [];
    const batch = {
      id: 1,
      queries: {
        f: {
          over: [1],
          bind_row: 'row',
          for_each: { id: 2, queries: { w: { insert_into: 'main', values: [{ gamma: 1 }] } } },
        },
      },
    };
    // The deep walk finds `main` INSIDE the for_each body: scope table,
    // lowering context and pre-touch all see it.
    const prepared = prepareDictionaryRequest(
      { op: 'execute', query_version: 5, db: 'app', batch },
      cache,
      (r) => (r as { db?: string }).db,
    );
    expect((prepared.request as { batch: { scopes?: unknown } }).batch.scopes)
      .toEqual([['main', INC_MAIN]]);
    expect(prepared.ctx?.dictionary?.repo()).toBe('main');
    const response = await executeWithDictionary(
      cache,
      async () => ({
        id: 1,
        results: { r: { records: [idRow(100n) as unknown as Record<string, WireValue>] } },
        execution_plan: [],
        execution_time_us: 0,
      } as BatchResponse),
      {
        touch: async (_db: string, repo: string, names: readonly string[]) => {
          touched.push([repo, [...names]]);
          return names.map((_, index) => BigInt(100 + index));
        },
        dump: async () => { throw new Error('dump must not be needed'); },
      },
      'app',
      batch,
    );
    expect(touched).toEqual([['main', ['gamma']]]);
    expect(response.results['r']?.records).toHaveLength(1);
  });

  it('executeWithDictionary pre-touches spellings found ONLY in nested bodies', async () => {
    const cache = twoRepoCache();
    const touched: Array<[string, string[]]> = [];
    const response = await executeWithDictionary(
        cache,
        async () => ({
          id: 1,
          results: { r: { records: [idRow(100n) as unknown as Record<string, WireValue>] } },
          execution_plan: [],
          execution_time_us: 0,
        } as BatchResponse),
        {
          touch: async (_db: string, repo: string, names: readonly string[]) => {
            touched.push([repo, [...names]]);
            return names.map((_, index) => BigInt(100 + index));
          },
          dump: async () => { throw new Error('dump must not be needed'); },
        },
        'app',
        {
          id: 1,
          queries: {
            s: { batch: { id: 2, queries: { inner: { insert_into: 'main', values: [{ gamma: 1 }] } } } },
          },
        },
      );
    // The nested body's spelling reached the op-61 pre-touch of ITS repo.
    expect(touched).toEqual([['main', ['gamma']]]);
    expect(cache.fieldMap('app', 'main')?.getId('gamma')).toBe(100n);
    expect(response.results['r']?.records).toHaveLength(1);
  });
});
