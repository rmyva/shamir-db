/**
 * Unit tests for interner-ops: encodeRecordIdMsgpack, qvHasOperandMarker,
 * collectFieldNames, deinternResponse.
 */

import { describe, it, expect } from 'vitest';
import { decode as msgpackDecode } from '@msgpack/msgpack';
import { FieldMap, InternerCacheRegistry } from '../field-map.js';
import {
  encodeRecordIdMsgpack,
  qvHasOperandMarker,
  collectFieldNames,
  deinternResponse,
} from '../interner-ops.js';
import { executeWithTouch } from '../../client/client-internals.js';
import {
  param,
  queryRef,
  fn,
  expr,
  cond,
  eq,
} from '../../builders/read/filter.js';
import { insert } from '../../builders/write/write.js';
import { Batch } from '../../builders/write/batch.js';
import type { BatchResponse } from '../../types/write/batch.js';
import type { WireValue } from '../../types/write/write.js';

// ── helpers ──────────────────────────────────────────────────────────────────

/** Build a FieldMap with pre-populated entries. */
function buildFieldMap(entries: [string, bigint][]): FieldMap {
  const fm = new FieldMap();
  for (const [name, id] of entries) {
    fm.insertEntry(name, id);
  }
  return fm;
}

/**
 * Parse a bin8 key from bytes at position, returning the LE id and new pos.
 * Expects 0xc4 marker.
 */
function readBinKey(bytes: Uint8Array, pos: number): { id: number; end: number } {
  expect(bytes[pos]).toBe(0xc4); // bin8
  const len = bytes[pos + 1];
  const payload = bytes.subarray(pos + 2, pos + 2 + len);
  let id = 0;
  for (let i = 0; i < len; i++) {
    id |= payload[i] << (i * 8);
  }
  return { id, end: pos + 2 + len };
}

// ── encodeRecordIdMsgpack ───────────────────────────────────────────────────

describe('encodeRecordIdMsgpack', () => {
  it('encodes a flat record with id-keyed bin keys', () => {
    const fm = buildFieldMap([
      ['name', 1n],
      ['age', 2n],
    ]);
    const record = { name: 'Alice', age: 30 };
    const bytes = encodeRecordIdMsgpack(record, fm);

    // Should start with a fixmap header for 2 entries.
    expect(bytes[0]).toBe(0x82); // fixmap(2)

    // Parse the two entries manually.
    const key1 = readBinKey(bytes, 1);
    expect(key1.id).toBe(1); // name -> id 1

    const key2Start = findNextBinKey(bytes, key1.end);
    const key2 = readBinKey(bytes, key2Start);
    expect(key2.id).toBe(2); // age -> id 2
  });

  it('round-trips through encode + deintern', () => {
    const fm = buildFieldMap([
      ['name', 1n],
      ['score', 2n],
    ]);
    const record = { name: 'Bob', score: 99 };
    const encoded = encodeRecordIdMsgpack(record, fm);

    // De-intern: wrap in a fake response and deintern.
    const registry = new InternerCacheRegistry();
    const regFm = registry.getOrCreate('db', 'main');
    regFm.insertEntry('name', 1n);
    regFm.insertEntry('score', 2n);

    const response = {
      id: 1,
      results: {
        q: { records: [encoded] },
      },
      execution_plan: [['q']],
      execution_time_us: 0,
    } as unknown as BatchResponse;

    const result = deinternResponse(registry, 'db', response, ['main']);
    const rec = result.results['q'].records[0] as Record<string, unknown>;
    expect(rec['name']).toBe('Bob');
    expect(rec['score']).toBe(99);
  });

  it('encodes nested map keys recursively', () => {
    const fm = buildFieldMap([
      ['profile', 1n],
      ['age', 2n],
      ['city', 3n],
    ]);
    const record = {
      profile: {
        age: 25,
        city: 'Berlin',
      },
    };
    const encoded = encodeRecordIdMsgpack(record, fm);

    // Round-trip via deintern.
    const registry = new InternerCacheRegistry();
    const regFm = registry.getOrCreate('db', 'main');
    regFm.insertEntry('profile', 1n);
    regFm.insertEntry('age', 2n);
    regFm.insertEntry('city', 3n);

    const response = {
      id: 1,
      results: { q: { records: [encoded] } },
      execution_plan: [['q']],
      execution_time_us: 0,
    } as unknown as BatchResponse;

    const result = deinternResponse(registry, 'db', response, ['main']);
    const rec = result.results['q'].records[0] as Record<string, unknown>;
    const profile = rec['profile'] as Record<string, unknown>;
    expect(profile['age']).toBe(25);
    expect(profile['city']).toBe('Berlin');
  });

  it('uses minimal LE encoding for ids > 255', () => {
    const fm = buildFieldMap([['field_a', 300n]]);
    const record = { field_a: 'value' };
    const bytes = encodeRecordIdMsgpack(record, fm);

    // Map header + bin8 key.
    expect(bytes[0]).toBe(0x81); // fixmap(1)
    expect(bytes[1]).toBe(0xc4); // bin8
    expect(bytes[2]).toBe(2);    // key length = 2
    // id=300 -> LE: [0x2C, 0x01]
    expect(bytes[3]).toBe(300 & 0xFF);       // 0x2C = 44
    expect(bytes[4]).toBe((300 >> 8) & 0xFF); // 0x01
  });

  it('throws when a field name is not in the FieldMap', () => {
    const fm = buildFieldMap([['known', 1n]]);
    const record = { known: 'ok', unknown: 'fail' };
    expect(() => encodeRecordIdMsgpack(record, fm)).toThrow(
      "field 'unknown' not in FieldMap",
    );
  });

  it('handles arrays in values without interning array elements', () => {
    const fm = buildFieldMap([['tags', 1n]]);
    const record = { tags: ['a', 'b', 'c'] };
    const encoded = encodeRecordIdMsgpack(record, fm);

    // Round-trip.
    const registry = new InternerCacheRegistry();
    registry.getOrCreate('db', 'main').insertEntry('tags', 1n);
    const response = {
      id: 1,
      results: { q: { records: [encoded] } },
      execution_plan: [['q']],
      execution_time_us: 0,
    } as unknown as BatchResponse;
    const result = deinternResponse(registry, 'db', response, ['main']);
    const rec = result.results['q'].records[0] as Record<string, unknown>;
    expect(rec['tags']).toEqual(['a', 'b', 'c']);
  });

  it('handles null values', () => {
    const fm = buildFieldMap([['field', 1n]]);
    const record = { field: null };
    const encoded = encodeRecordIdMsgpack(record, fm);

    const registry = new InternerCacheRegistry();
    registry.getOrCreate('db', 'main').insertEntry('field', 1n);
    const response = {
      id: 1,
      results: { q: { records: [encoded] } },
      execution_plan: [['q']],
      execution_time_us: 0,
    } as unknown as BatchResponse;
    const result = deinternResponse(registry, 'db', response, ['main']);
    const rec = result.results['q'].records[0] as Record<string, unknown>;
    expect(rec['field']).toBeNull();
  });
});

// ── qvHasOperandMarker ───────────────────────────────────────────────────────────

describe('qvHasOperandMarker', () => {
  it('returns false for plain objects', () => {
    expect(qvHasOperandMarker({ name: 'Alice', age: 30 })).toBe(false);
  });

  it('returns true for top-level $fn', () => {
    expect(qvHasOperandMarker({ $fn: 'now', args: [] })).toBe(true);
  });

  it('returns true for nested $fn', () => {
    expect(
      qvHasOperandMarker({
        profile: { $fn: 'compute', args: [1] },
      }),
    ).toBe(true);
  });

  it('returns true for $fn inside array', () => {
    expect(qvHasOperandMarker([{ $fn: 'gen_id' }])).toBe(true);
  });

  it('returns false for null', () => {
    expect(qvHasOperandMarker(null)).toBe(false);
  });

  it('returns false for scalars', () => {
    expect(qvHasOperandMarker(42)).toBe(false);
    expect(qvHasOperandMarker('hello')).toBe(false);
    expect(qvHasOperandMarker(true)).toBe(false);
  });
});

// ── collectFieldNames ───────────────────────────────────────────────────────

describe('collectFieldNames', () => {
  it('collects field names from INSERT values', () => {
    const out = new Map<string, string[]>();
    collectFieldNames(
      {
        insert_into: 'users',
        values: [
          { name: 'Alice', age: 30 },
          { name: 'Bob', score: 100 },
        ],
      },
      out,
    );
    const names = out.get('main')!;
    expect(names).toContain('name');
    expect(names).toContain('age');
    expect(names).toContain('score');
  });

  it('collects nested map keys recursively', () => {
    const out = new Map<string, string[]>();
    collectFieldNames(
      {
        insert_into: 'users',
        values: [{ profile: { city: 'NYC' } }],
      },
      out,
    );
    const names = out.get('main')!;
    expect(names).toContain('profile');
    expect(names).toContain('city');
  });

  it('extracts repo from tuple table-ref', () => {
    const out = new Map<string, string[]>();
    collectFieldNames(
      {
        insert_into: ['custom_repo', 'users'],
        values: [{ id: 1 }],
      },
      out,
    );
    expect(out.has('custom_repo')).toBe(true);
    expect(out.get('custom_repo')!).toContain('id');
  });

  it('collects from SET (upsert) key and value', () => {
    const out = new Map<string, string[]>();
    collectFieldNames(
      {
        set: 'users',
        key: { user_id: 'u1' },
        value: { name: 'Alice', email: 'a@b.c' },
      },
      out,
    );
    const names = out.get('main')!;
    expect(names).toContain('user_id');
    expect(names).toContain('name');
    expect(names).toContain('email');
  });

  it('collects from UPDATE set', () => {
    const out = new Map<string, string[]>();
    collectFieldNames(
      {
        update: 'users',
        set: { score: 42 },
      },
      out,
    );
    const names = out.get('main')!;
    expect(names).toContain('score');
  });

  it('ignores read ops', () => {
    const out = new Map<string, string[]>();
    collectFieldNames(
      { from: 'users', repo: 'main' },
      out,
    );
    expect(out.size).toBe(0);
  });
});

// ── deinternResponse ────────────────────────────────────────────────────────

describe('deinternResponse', () => {
  it('de-interns id-keyed records back to name-keyed objects', () => {
    const registry = new InternerCacheRegistry();
    const fm = registry.getOrCreate('testdb', 'main');
    fm.insertEntry('name', 1n);
    fm.insertEntry('age', 2n);

    // Encode a record as id-keyed msgpack.
    const encodeFm = buildFieldMap([
      ['name', 1n],
      ['age', 2n],
    ]);
    const idBytes = encodeRecordIdMsgpack({ name: 'Alice', age: 30 }, encodeFm);

    const response = {
      id: 1,
      results: {
        q: {
          records: [idBytes] as unknown[],
        },
      },
      execution_plan: [['q']],
      execution_time_us: 100,
    } as unknown as BatchResponse;

    const deinterned = deinternResponse(registry, 'testdb', response, ['main']);
    const rec = deinterned.results['q'].records[0] as Record<string, unknown>;
    expect(rec['name']).toBe('Alice');
    expect(rec['age']).toBe(30);
  });

  it('passes through non-id-keyed records unchanged', () => {
    const registry = new InternerCacheRegistry();
    const response = {
      id: 1,
      results: {
        q: {
          records: [{ name: 'Bob', age: 25 }],
        },
      },
      execution_plan: [['q']],
      execution_time_us: 50,
    } as unknown as BatchResponse;

    const result = deinternResponse(registry, 'testdb', response, ['main']);
    const rec = result.results['q'].records[0] as Record<string, unknown>;
    expect(rec['name']).toBe('Bob');
    expect(rec['age']).toBe(25);
  });
});

// ── helper ──────────────────────────────────────────────────────────────────

/**
 * Scan bytes from `start` to find the next bin8 key marker (0xc4),
 * skipping over encoded values.
 */
function findNextBinKey(bytes: Uint8Array, start: number): number {
  // Simple scan: find next 0xc4 that looks like a bin key.
  for (let i = start; i < bytes.length - 1; i++) {
    if (bytes[i] === 0xc4 && bytes[i + 1] >= 1 && bytes[i + 1] <= 8) {
      return i;
    }
  }
  throw new Error('no bin key found');
}

// ── wire-dict-2 operand preflight: qvHasOperandMarker matrix ─────────────────────
//
// The id-keyed INSERT drain must retain ANY row carrying an executable
// operand marker on the typed `values` path. The server-side write-value
// resolver recognizes five marker names ($param, $query, $fn, $cond, $expr);
// the client-side diversion predicate must recognize all five anywhere in
// the row tree — as a bare marker value, nested inside an object, inside an
// array, and inside the array representation used for set values (TS
// `WireValue` has no `Set` variant: sets travel as arrays on the wire, so a
// marker inside an array is the set-value analogue).

const EXECUTABLE_MARKERS: WireValue[] = [
  param('batch_name') as WireValue, // { $param: "batch_name" }
  queryRef('@users') as WireValue, // { $query: "@users" }
  queryRef('@users', '[0].id') as WireValue, // { $query: "@users", path: ... }
  fn('NOW') as WireValue, // { $fn: "NOW" }
  fn('compute', [1, 2]) as WireValue, // { $fn: { name, args } }
  expr('add', [1, 2]) as unknown as WireValue, // { $expr: { op: "add", args: [1, 2] } }
  cond(eq('flag', true), 'yes', 'no') as unknown as WireValue, // { $cond: { if, then, else } }
];

describe('qvHasOperandMarker: executable operand matrix', () => {
  it('detects every marker as a bare marker value', () => {
    for (const marker of EXECUTABLE_MARKERS) {
      expect(qvHasOperandMarker(marker)).toBe(true);
    }
  });

  it('detects every marker nested inside an object value', () => {
    for (const marker of EXECUTABLE_MARKERS) {
      expect(qvHasOperandMarker({ meta: { computed: marker } })).toBe(true);
    }
  });

  it('detects every marker inside an array', () => {
    for (const marker of EXECUTABLE_MARKERS) {
      expect(qvHasOperandMarker(['literal', marker])).toBe(true);
    }
  });

  // TS represents set values as arrays on the wire (`WireValue` has no Set
  // variant), so an array containing the marker is the marker-in-set case.
  it('detects every marker in the set-array representation', () => {
    for (const marker of EXECUTABLE_MARKERS) {
      expect(qvHasOperandMarker({ tags: [marker] })).toBe(true);
    }
  });

  it('detects deep markers through mixed containers', () => {
    const row = {
      name: 'x',
      profile: {
        tags: ['a'],
        meta: { scores: [1, { total: cond(eq('a', 1), 1, 2) }] },
      },
    };
    expect(qvHasOperandMarker(row as WireValue)).toBe(true);
  });

  it('ignores non-executable dollar-prefixed keys (control)', () => {
    expect(qvHasOperandMarker({ $notamarker: 1 } as WireValue)).toBe(false);
    expect(
      qvHasOperandMarker({ profile: { $literal_key: 'x' } } as WireValue),
    ).toBe(false);
  });

  it('ignores ordinary literal rows (control)', () => {
    expect(qvHasOperandMarker({ name: 'Alice', age: 30 })).toBe(false);
    expect(qvHasOperandMarker({ profile: { city: 'Berlin' } })).toBe(false);
  });

  it('keeps standalone $ref data literal and retains nested $fn argument refs', () => {
    expect(qvHasOperandMarker({ $ref: ['email'] } as unknown as WireValue)).toBe(false);
    const nested = { normalized: { $fn: { name: 'strings/lower', args: [{ $ref: ['email'] }] } } };
    expect(qvHasOperandMarker(nested as unknown as WireValue)).toBe(true);
  });
});

// ── wire-dict-2 operand preflight: executeWithTouch INSERT drain ────────────

/** Minimal BatchResponse for the execute callback. */
function minimalBatchResponse(): BatchResponse {
  return {
    id: 1,
    results: {},
    execution_plan: [],
    execution_time_us: 0,
  } as unknown as BatchResponse;
}

/**
 * Run the pure exported `executeWithTouch` helper against a typed INSERT
 * batch built with `write.insert` + `Batch`, capture the outgoing batch
 * passed to the execute callback, and return its `queries` map.
 *
 * The touch function interns every requested name into the repo FieldMap
 * with deterministic ids (1-based in the sorted request order) and returns
 * the `name → id` Map.
 */
async function runInsertDrain(
  rows: { [key: string]: WireValue }[],
): Promise<{
  queries: Record<string, Record<string, unknown>>;
  /** Field names the touch callback received, in request order. */
  touchedNames: string[][];
  /** The registry's repo FieldMap after the drain. */
  fm: FieldMap;
}> {
  const registry = new InternerCacheRegistry();
  const captured: object[] = [];
  const touchedNames: string[][] = [];

  const execute = async (
    _db: string,
    batch: object,
  ): Promise<BatchResponse> => {
    captured.push(batch);
    return minimalBatchResponse();
  };

  const touchFieldsFn = async (
    db: string,
    repo: string,
    names: string[],
  ): Promise<Map<string, bigint>> => {
    const fm = registry.getOrCreate(db, repo);
    touchedNames.push([...names]);
    const out = new Map<string, bigint>();
    names.forEach((name, i) => {
      const id = BigInt(i + 1);
      fm.insertEntry(name, id);
      out.set(name, id);
    });
    return out;
  };

  const batch = Batch.create(1)
    .add('ins', insert('users', rows))
    .build();
  await executeWithTouch(registry, 2, execute, touchFieldsFn, 'testdb', batch);

  expect(captured.length).toBe(1);
  const wire = captured[0] as Record<string, unknown>;
  return {
    queries: wire['queries'] as Record<string, Record<string, unknown>>,
    touchedNames,
    fm: registry.getOrCreate('testdb', 'main'),
  };
}

/** Assert that a marker row stayed on `values` with empty idmsgpack. */
function expectRowRetainedOnValues(
  entry: Record<string, unknown>,
  row: { [key: string]: WireValue },
): void {
  expect(entry['values']).toEqual([row]);
  const drained = entry['records_idmsgpack'] as Uint8Array[] | undefined;
  expect(drained === undefined || drained.length === 0).toBe(true);
}

describe('executeWithTouch INSERT drain: executable operand matrix', () => {
  it('retains a bare $param row on values', async () => {
    const row = { name: param('batch_name') as WireValue };
    const { queries } = await runInsertDrain([row]);
    expectRowRetainedOnValues(queries['ins'], row);
  });

  it('retains a bare $query row (with and without path) on values', async () => {
    const row = { owner: queryRef('@users') as WireValue };
    const { queries } = await runInsertDrain([row]);
    expectRowRetainedOnValues(queries['ins'], row);

    const rowPath = { id: queryRef('@users', '[0].id') as WireValue };
    const { queries: queriesPath } = await runInsertDrain([rowPath]);
    expectRowRetainedOnValues(queriesPath['ins'], rowPath);
  });

  it('retains a bare $fn row on values', async () => {
    const row = { created_at: fn('NOW') as WireValue };
    const { queries } = await runInsertDrain([row]);
    expectRowRetainedOnValues(queries['ins'], row);
  });

  it('retains a bare $cond row on values', async () => {
    const row = { status: cond(eq('flag', true), 'on', 'off') as unknown as WireValue };
    const { queries } = await runInsertDrain([row]);
    expectRowRetainedOnValues(queries['ins'], row);
  });

  it('retains a bare $expr row on values', async () => {
    const row = { total: expr('add', [1, 2]) as unknown as WireValue };
    const { queries } = await runInsertDrain([row]);
    expectRowRetainedOnValues(queries['ins'], row);
  });

  it('retains rows with markers nested in objects / arrays / set-arrays', async () => {
    const nested = { profile: { tag: param('tag') as WireValue } };
    const { queries: queriesNested } = await runInsertDrain([nested]);
    expectRowRetainedOnValues(queriesNested['ins'], nested);

    const inArray = { aliases: [queryRef('@users') as WireValue] };
    const { queries: queriesArray } = await runInsertDrain([inArray]);
    expectRowRetainedOnValues(queriesArray['ins'], inArray);

    // TS encodes set values as arrays on the wire (no Set variant in
    // `WireValue`), so this is the marker-in-set case.
    const inSet = { tags: [fn('NOW') as WireValue] };
    const { queries: queriesSet } = await runInsertDrain([inSet]);
    expectRowRetainedOnValues(queriesSet['ins'], inSet);
  });

  it('retains a row with a deep $expr under mixed containers on values', async () => {
    const row = {
      name: 'x',
      profile: { scores: [1, { total: expr('add', [1, 2]) as unknown as WireValue }] },
    };
    const { queries } = await runInsertDrain([row]);
    expectRowRetainedOnValues(queries['ins'], row);
  });

  it('drains an ordinary literal row into records_idmsgpack (control)', async () => {
    const row = { name: 'Alice', age: 30 };
    const { queries } = await runInsertDrain([row]);
    const entry = queries['ins'];
    expect(entry['values']).toEqual([]);
    const drained = entry['records_idmsgpack'] as Uint8Array[];
    expect(drained.length).toBe(1);
    // Decode the id-keyed bytes manually: bin8 key with the FieldMap id of
    // 'name', msgpack-encoded value 'Alice'.
    const bytes = drained[0];
    expect(bytes[0]).toBe(0x82); // fixmap(2)
    // Touch ids are assigned in sorted-name order: 'age' -> 1, 'name' -> 2.
    // The first record key is 'name' (string key, not numeric data).
    const key1 = readBinKey(bytes, 1);
    expect(key1.id).toBe(2);
    const nameValue = msgpackDecode(bytes.subarray(key1.end, key1.end + 6));
    expect(nameValue).toBe('Alice');
  });

  it('drains a row with a non-executable dollar key (control)', async () => {
    const row = { profile: { $literal_key: 'x' } };
    const { queries } = await runInsertDrain([row]);
    const entry = queries['ins'];
    // Not an executable marker -> fully drained to id-keyed bytes.
    expect(entry['values']).toEqual([]);
    const drained = entry['records_idmsgpack'] as Uint8Array[];
    expect(drained.length).toBe(1);
    // Touch ids assigned in sorted-name order: '$literal_key' -> 1, 'profile' -> 2.
    const bytes = drained[0];
    expect(bytes[0]).toBe(0x81); // fixmap(1)
    const topKey = readBinKey(bytes, 1);
    expect(topKey.id).toBe(2); // 'profile' interned as an ordinary field
    // Value of 'profile' is a nested fixmap(1) whose key is the interned id
    // of the non-marker '$literal_key'.
    expect(bytes[topKey.end]).toBe(0x81);
    const nestedKey = readBinKey(bytes, topKey.end + 1);
    expect(nestedKey.id).toBe(1); // '$literal_key' interned as an ordinary field
  });

  it('interns a digit-looking field name by string, not numeric id (control)', async () => {
    const row = { '42': 'v' };
    const { queries, touchedNames, fm } = await runInsertDrain([row]);

    // §9.4 control, strengthened: the drain must have passed the OPAQUE
    // STRING name "42" to touch (never the integer 42), and the registry's
    // FieldMap must map that string name to id 1n.
    expect(touchedNames.length).toBe(1);
    expect(touchedNames[0]).toContain('42');
    expect(fm.getId('42')).toBe(1n);

    const entry = queries['ins'];
    expect(entry['values']).toEqual([]);
    const drained = entry['records_idmsgpack'] as Uint8Array[];
    expect(drained.length).toBe(1);

    const bytes = drained[0];
    expect(bytes[0]).toBe(0x81); // fixmap(1)
    const key = readBinKey(bytes, 1);
    // The outgoing id-keyed key is the FieldMap id interned for the NAME
    // "42" (1n) — it must NOT be interpreted as numeric protocol id 42.
    expect(key.id).toBe(1);
    expect(key.id).not.toBe(42);
    expect(msgpackDecode(bytes.subarray(key.end))).toBe('v');
  });
});
