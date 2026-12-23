/**
 * Field-path lowering through the delivered dictionary scope.
 */

import { describe, expect, it } from 'vitest';
import { Query } from '../../../../../../../builders/read/query.js';
import { filter } from '../../../../../../../builders/read/filter.js';
import { select } from '../../../../../../../builders/read/select.js';
import { insert, update } from '../../../../../../../builders/write/write.js';
import { createIndex } from '../../../../../../../builders/ddl/index.js';
import { encodeDbRequest } from '../../../../../root/request.js';
import { WireWriter } from '../../../../../primitives/writer.js';
import { writeWriteDVal } from '../../../c4e/dval.js';
import { lowerDbRequest } from '../db-bridge.js';
import {
  DictionaryCache,
  DictionaryFieldError,
  RepoDictionaryScope,
} from '../../../../../../dictionary/dictionary-cache.js';
import type { BridgeContext, BridgeDictionary } from '../lower-schema.js';

interface LoweredRequest {
  batch: { queries?: Record<string, { op: Record<string, unknown> }> };
}

function scope(
  entries: [bigint, string][],
  touch?: (names: readonly string[]) => ReadonlyMap<string, bigint>,
) {
  const cache = new DictionaryCache();
  cache.applySnapshots([{
    database: 'app',
    repo: 'main',
    incarnation: new Uint8Array(16).fill(1),
    watermark: BigInt(entries.length),
    complete: true,
    entries,
  }]);
  return new RepoDictionaryScope(cache, 'app', 'main', touch);
}

function executeRoot(batch: object): Record<string, unknown> {
  return { op: 'execute', query_version: 4, db: 'app', batch };
}

const hexOfBytes = (bytes: Uint8Array): string =>
  [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');

function lowerWith(
  batch: object,
  dictionary: RepoDictionaryScope,
): { lowered: LoweredRequest; op: Record<string, unknown> } {
  const lowered = lowerDbRequest(
    executeRoot(batch),
    { dictionary: dictionary as unknown as BridgeDictionary },
  ) as unknown as LoweredRequest;
  const op = lowered.batch.queries?.['0']?.op;
  if (op === undefined) throw new Error('lowered request carries no op slot 0');
  return { lowered, op };
}

describe('bridge: field paths through the dictionary', () => {
  it('filter target lowers and the frame encodes', () => {
    const dictionary = scope([[1n, 'a']]);
    const { lowered, op } = lowerWith(
      { id: 1, queries: { q: Query.from('users').where(filter.eq('a', 1)).build() } },
      dictionary,
    );
    expect(op['where']).toEqual({
      variant: 'eq',
      field: [1n],
      value: { variant: 'Int', value: 1 },
    });
    const bytes = encodeDbRequest(lowered as never);
    expect(bytes).toBeInstanceOf(Uint8Array);
    expect(bytes.length).toBeGreaterThan(0);
  });

  it('select, where, group and order lower field paths', () => {
    const dictionary = scope([[1n, 'a'], [2n, 'b'], [3n, 'c']]);
    const query = Query.from('users')
      .select([
        select.field('a', 'x'),
        select.aggregate('sum', 'b'),
        select.aggregateFn('percentile', 'c'),
        select.expr({ op: 'field', path: ['a'] }),
      ])
      .where(filter.and([filter.eq('a', 1), filter.valueGt(filter.ref('b'), 1)]))
      .groupBy('a')
      .having(filter.gt('b', 2))
      .orderByDesc('b')
      .build();
    const { op } = lowerWith({ id: 1, queries: { q: query } }, dictionary);
    const selectForm = op['select'] as { items?: Record<string, unknown>[] } | undefined;
    const items = selectForm?.items ?? [];
    expect(items[0]?.['path']).toEqual([1n]);
    expect(items[1]?.['field']).toEqual({ variant: 'Field', 0: [2n] });
    expect(items[2]?.['field']).toEqual({ variant: 'Field', 0: [3n] });
    expect(items[3]?.['expr']).toEqual({ variant: 'field', path: [1n] });
    const where = op['where'] as { filters?: Record<string, unknown>[] } | undefined;
    expect(where?.filters?.[0]?.['field']).toEqual([1n]);
    expect(where?.filters?.[1]?.['left']).toEqual({ variant: 'FieldRef', path: [2n] });
    const group = op['group_by'] as { fields?: unknown; having?: Record<string, unknown> } | undefined;
    expect(group?.fields).toEqual([[1n]]);
    expect(group?.having?.['field']).toEqual([2n]);
    const order = op['order_by'] as { items?: Record<string, unknown>[] } | undefined;
    expect(order?.items?.[0]?.['field']).toEqual([2n]);
  });

  it('update set and returning fields lower', () => {
    const dictionary = scope([[1n, 'a'], [2n, 'b'], [3n, 'nested']]);
    const query = update('users')
      .set({ a: 2, nested: { b: 3 } })
      .where(filter.eq('b', 1))
      .returning('changed', ['a'])
      .build();
    const { op } = lowerWith({ id: 1, queries: { q: query } }, dictionary);
    expect(op['set']).toEqual({
      entries: [
        { key: 1n, value: 2 },
        { key: 3n, value: { entries: [{ key: 2n, value: 3 }] } },
      ],
    });
    expect((op['where'] as { field?: unknown } | undefined)?.field).toEqual([2n]);
    expect((op['select'] as { fields?: unknown } | undefined)?.fields).toEqual([[1n]]);
  });

  it('insert returning fields lower', () => {
    const dictionary = scope([[1n, 'a']]);
    const query = insert('users', [{ a: 1 }], { returningFields: ['a'] });
    const { op } = lowerWith({ id: 1, queries: { q: query } }, dictionary);
    expect(op['records_idmsgpack']).toHaveLength(1);
    expect((op['select'] as { fields?: unknown } | undefined)?.fields).toEqual([[1n]]);
  });

  it('create index fields and include lower', () => {
    const dictionary = scope([[1n, 'a'], [2n, 'b']]);
    // The builder requires sorted for include.
    const indexOp = createIndex('idx', 't', [['a']], {
      repo: 'main',
      sorted: true,
      include: [['b']],
    });
    const { op } = lowerWith({ id: 1, queries: { q: indexOp } }, dictionary);
    expect(op['fields']).toEqual([[1n]]);
    expect(op['include']).toEqual([[2n]]);
  });

  it('schema rule paths lower', () => {
    const dictionary = scope([[1n, 'a'], [2n, 'b']]);
    const { op } = lowerWith({
      id: 1,
      queries: {
        q: {
          set_table_schema: 'users',
          repo: 'main',
          schema: [{
            path: ['a'],
            type: 'string',
            compare: { other: ['b'], op: '<' },
            foreign_key: { ref_table: 'p', ref_field: 'b', on_delete: 'restrict' },
          }],
        },
      },
    }, dictionary);
    const schema = op['schema'] as Record<string, unknown>[];
    expect(schema[0]?.['path']).toEqual([1n]);
    expect((schema[0]?.['compare'] as Record<string, unknown>)['other']).toEqual([2n]);
    expect((schema[0]?.['foreign_key'] as Record<string, unknown>)['ref_field']).toEqual([2n]);
  });

  it('a missing read field is a typed refusal naming the field', () => {
    const dictionary = scope([[2n, 'b']]);
    let raised: unknown;
    try {
      lowerWith(
        { id: 1, queries: { q: Query.from('users').where(filter.eq('a', 1)).build() } },
        dictionary,
      );
    } catch (caught) {
      raised = caught;
    }
    expect(raised).toBeInstanceOf(DictionaryFieldError);
    expect((raised as DictionaryFieldError).field).toBe('a');
  });

  it('a missing read field touches once and retries', () => {
    const touched: string[][] = [];
    const dictionary = scope([[2n, 'b']], (names) => {
      touched.push([...names]);
      const reply = new Map<string, bigint>();
      for (const name of names) reply.set(name, 7n);
      return reply;
    });
    const { op } = lowerWith(
      { id: 1, queries: { q: Query.from('users').where(filter.eq('a', 1)).build() } },
      dictionary,
    );
    expect((op['where'] as { field?: unknown } | undefined)?.field).toEqual([7n]);
    expect(touched).toEqual([['a']]);
  });

  it('a nested for-each operation uses its own repository scope', () => {
    const mainScope = scope([[1n, 'alpha']]);
    const hotCache = new DictionaryCache();
    hotCache.applySnapshots([{
      database: 'app',
      repo: 'hot',
      incarnation: new Uint8Array(16).fill(9),
      watermark: 1n,
      complete: true,
      entries: [[5n, 'zeta']],
    }]);
    const hotScope = new RepoDictionaryScope(hotCache, 'app', 'hot');
    const ctx = {
      dictionary: mainScope as unknown as BridgeDictionary,
      dictionaries: new Map<string, BridgeDictionary>([
        ['main', mainScope as unknown as BridgeDictionary],
        ['hot', hotScope as unknown as BridgeDictionary],
      ]),
    } as unknown as BridgeContext;
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: {
          loop: {
            over: [1],
            bind_row: 'row',
            for_each: {
              id: 2,
              queries: {
                r: Query.withRepo('hot', 't').where(filter.eq('zeta', 1)).build(),
              },
            },
          },
        },
      }),
      ctx,
    ) as unknown as LoweredRequest;
    const topOp = lowered.batch.queries?.['0']?.op;
    expect(topOp?.['variant']).toBe('for_each');
    const nested = topOp?.['batch'] as
      | { queries?: Record<string, { op: Record<string, unknown> }> }
      | undefined;
    const nestedOp = nested?.queries?.['0']?.op;
    expect((nestedOp?.['where'] as { field?: unknown } | undefined)?.field).toEqual([5n]);
  });

  it('update set lowers floats and bigints above i64::MAX and encodes them as DVal', () => {
    const dictionary = scope([[1n, 'price'], [2n, 'big']]);
    const query = update('users').set({ price: 1.5, big: 18446744073709551615n }).build();
    const { op } = lowerWith({ id: 1, queries: { q: query } }, dictionary);
    expect(op['set']).toEqual({
      entries: [
        { key: 1n, value: 1.5 },
        { key: 2n, value: 18446744073709551615n },
      ],
    });
    const writer = new WireWriter();
    writeWriteDVal(writer, op['set'], 'UpdateOp.set');
    expect(hexOfBytes(writer.finish())).toBe(
      '82c40101cb3ff8000000000000c40102' + `cf${'f'.repeat(16)}`,
    );
  });
});
