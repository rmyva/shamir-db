/**
 * Class (a) result-DVal projection (`field-id-wire-map-results.md` §2(a)):
 * a CALL result `DVal` map keyed by `K(F)` field ids is translated back to
 * spellings through the producing repo's delivered dictionary. An unknown
 * id triggers ONE explicit refresh of that repo and a retry; a second miss
 * fails closed with the typed WireFault code 1 fault object.
 */

import { describe, expect, it } from 'vitest';

import { decodeCallResultValue } from '../../client/api/internals.js';
import { DictionaryCache } from '../dictionary/dictionary-cache.js';
import {
  decodeResultDvalMap,
  WIRE_FAULT_UNKNOWN_FIELD_ID,
  type DvalFieldDictionary,
} from '../interner-ops.js';

/** A fake per-repo dictionary table: `database/repo -> { id-string: name }`. */
function fakeDictionary(
  tables: Readonly<Record<string, Readonly<Record<string, string>>>>,
): DvalFieldDictionary {
  return {
    fieldMap(database: string, repo: string) {
      const table = tables[`${database}/${repo}`];
      if (table === undefined) return undefined;
      const byId = new Map<bigint, string>();
      for (const [id, name] of Object.entries(table)) byId.set(BigInt(id), name);
      return { getName: (id: bigint) => byId.get(id) };
    },
  };
}

function map(entries: readonly { readonly key: bigint | number; readonly value: unknown }[]): unknown {
  return { entries: entries.map((entry) => ({ key: entry.key, value: entry.value })) };
}

describe('class (a) result DVal map projection', () => {
  it('translates K(F) map keys to spellings through the producing repo dictionary', async () => {
    const cache = fakeDictionary({
      'app/main': { '1': 'name', '2': 'age' },
    });
    const result = await decodeResultDvalMap(
      cache,
      'app',
      'main',
      map([
        { key: 1n, value: 'alice' },
        { key: 2n, value: 42n },
      ]),
      async () => {
        throw new Error('a known dictionary must not trigger a refresh');
      },
    );
    expect(result).toEqual({ ok: true, value: { name: 'alice', age: 42n } });
  });

  it('keeps a key called __proto__ out of the prototype', async () => {
    const result = await decodeResultDvalMap(
      fakeDictionary({ 'app/main': { '1': '__proto__', '2': 'role' } }),
      'app',
      'main',
      map([{ key: 1n, value: map([{ key: 2n, value: 'admin' }]) }]),
      async () => undefined,
    );
    const value = (result as { value: Record<string, unknown> }).value;
    expect(Object.getPrototypeOf(value)).toBe(Object.prototype);
    expect(Object.keys(value)).toEqual(['__proto__']);
    expect(value['role']).toBeUndefined();
  });

  it('walks nested maps and maps inside arrays', async () => {
    const cache = fakeDictionary({
      'app/main': { '1': 'user', '2': 'name', '3': 'items', '4': 'count' },
    });
    const result = await decodeResultDvalMap(
      cache,
      'app',
      'main',
      map([
        { key: 1n, value: map([{ key: 2n, value: 'alice' }]) },
        { key: 3n, value: [map([{ key: 4n, value: 7n }])] },
      ]),
    );
    expect(result).toEqual({
      ok: true,
      value: { user: { name: 'alice' }, items: [{ count: 7n }] },
    });
  });

  it('uses the producing repo, not another repo with the same id', async () => {
    const cache = fakeDictionary({
      'app/main': { '1': 'main_name' },
      'app/orders': { '1': 'order_name' },
    });
    const result = await decodeResultDvalMap(
      cache,
      'app',
      'orders',
      map([{ key: 1n, value: 'x' }]),
    );
    expect(result).toEqual({ ok: true, value: { order_name: 'x' } });
  });

  it('an unknown id triggers exactly one refresh of the producing repo and retries', async () => {
    const tables: Record<string, Record<string, string>> = {
      'app/orders': { '1': 'name' },
    };
    const cache = fakeDictionary(tables);
    const calls: [string, string][] = [];
    const result = await decodeResultDvalMap(
      cache,
      'app',
      'orders',
      map([
        { key: 1n, value: 'x' },
        { key: 5n, value: 'y' },
      ]),
      async (database, repo) => {
        calls.push([database, repo]);
        tables['app/orders']!['5'] = 'extra';
      },
    );
    expect(calls).toEqual([['app', 'orders']]);
    expect(result).toEqual({ ok: true, value: { name: 'x', extra: 'y' } });
  });

  it('a second miss fails closed with the typed unknown_field_id fault object', async () => {
    const cache = fakeDictionary({ 'app/orders': { '1': 'name' } });
    let refreshes = 0;
    const result = await decodeResultDvalMap(
      cache,
      'app',
      'orders',
      map([
        { key: 1n, value: 'x' },
        { key: 99n, value: 'y' },
      ]),
      async () => {
        refreshes += 1;
      },
    );
    expect(refreshes).toBe(1);
    expect(result).toEqual({
      ok: false,
      fault: {
        kind: 'wire_fault',
        code: WIRE_FAULT_UNKNOWN_FIELD_ID,
        keyIndex: 1,
        fieldId: 99n,
      },
    });
    if (!result.ok) {
      expect(WIRE_FAULT_UNKNOWN_FIELD_ID).toBe(1);
      expect(Object.keys(result.fault).sort()).toEqual(['code', 'fieldId', 'keyIndex', 'kind']);
    }
  });

  it('without a refresh hook an unknown id fails closed immediately', async () => {
    const cache = fakeDictionary({ 'app/orders': { '1': 'name' } });
    const result = await decodeResultDvalMap(
      cache,
      'app',
      'orders',
      map([{ key: 4n, value: true }]),
    );
    expect(result).toEqual({
      ok: false,
      fault: { kind: 'wire_fault', code: 1, keyIndex: 0, fieldId: 4n },
    });
  });

  it('a repo with no delivered dictionary surfaces the unknown id after one refresh', async () => {
    const cache = fakeDictionary({});
    let refreshes = 0;
    const result = await decodeResultDvalMap(
      cache,
      'app',
      'cold',
      map([{ key: 7n, value: null }]),
      async () => {
        refreshes += 1;
      },
    );
    expect(refreshes).toBe(1);
    expect(result).toEqual({
      ok: false,
      fault: { kind: 'wire_fault', code: 1, keyIndex: 0, fieldId: 7n },
    });
  });

  it('decodeCallResultValue projects a CALL result through the delivered dictionary', async () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([{
      database: 'app',
      repo: 'orders',
      incarnation: new Uint8Array(16),
      watermark: 2n,
      complete: true,
      entries: [[1n, 'name'], [2n, 'total']],
    }]);
    const result = await decodeCallResultValue(
      cache,
      'app',
      'orders',
      map([
        { key: 1n, value: 'alice' },
        { key: 2n, value: map([{ key: 2n, value: 9n }]) },
      ]),
    );
    // Key 2 nested inside the `total` map resolves to `total` too: both ids
    // share the one delivered dictionary of the producing repo.
    expect(result).toEqual({ ok: true, value: { name: 'alice', total: { total: 9n } } });
  });
});
