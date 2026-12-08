/**
 * Write-builder wire-shape tests.
 *
 * The authority for every shape is `crates/query/shamir-query-types/src/write/types.rs`
 * (serde: skip_serializing_if, rename = "where", rename_all = "lowercase",
 * default values) cross-checked with `table_refilter.rs` for TableRef serialisation.
 */

import { describe, it, expect } from 'vitest';
import { encode, decode } from '@msgpack/msgpack';
import { write } from '../write.js';
import { filter } from '../../read/filter.js';

// ── insert ───────────────────────────────────────────────────────────

describe('insert', () => {
  it('single record → array of one, default repo → bare string', () => {
    const op = write.insert('users', { name: 'Alice', age: 30 });
    expect(op).toEqual({
      insert_into: 'users',
      values: [{ name: 'Alice', age: 30 }],
    });
  });

  it('array of records, default repo → bare string', () => {
    const op = write.insert('users', [
      { name: 'Alice' },
      { name: 'Bob' },
    ]);
    expect(op).toEqual({
      insert_into: 'users',
      values: [{ name: 'Alice' }, { name: 'Bob' }],
    });
  });

  it('explicit repo → [repo, table] tuple', () => {
    const op = write.insert('sessions', { id: 1 }, { repo: 'hot' });
    expect(op).toEqual({
      insert_into: ['hot', 'sessions'],
      values: [{ id: 1 }],
    });
  });

  it('repo "main" collapses to bare string', () => {
    const op = write.insert('users', { id: 1 }, { repo: 'main' });
    expect(op.insert_into).toBe('users');
  });

  it('opts.returningFields emits select.fields projection', () => {
    const op = write.insert('users', { name: 'Alice', age: 30 }, {
      returningFields: ['name'],
    });
    expect(op.select).toEqual({ fields: ['name'] });
  });

  it('without returningFields omits select key', () => {
    const op = write.insert('users', { name: 'Alice' });
    expect(op).not.toHaveProperty('select');
  });

  // ── on_conflict select (task #2197) ────────────────────────────────

  it('.onConflictSelect emits exactly {target, action:"select"} and stays on values', () => {
    const op = write
      .insert('tags', [{ name: 'gold' }])
      .onConflictSelect(['name']);
    // Exact wire shape — no extra keys.
    expect(op).toEqual({
      insert_into: 'tags',
      values: [{ name: 'gold' }],
      on_conflict: { target: ['name'], action: 'select' },
    });
    expect(Object.keys(op.on_conflict ?? {}).sort()).toEqual([
      'action',
      'target',
    ]);
  });

  it('without .onConflictSelect the op is byte-identical to the legacy shape', () => {
    const op = write.insert('users', { name: 'Alice' });
    // `toEqual` is an exact-shape check: the op carries NO `on_conflict`
    // key at all (omitted on the wire → today's bytes, byte-for-byte).
    expect(op).toEqual({
      insert_into: 'users',
      values: [{ name: 'Alice' }],
    });
    expect(op).not.toHaveProperty('on_conflict');
    expect(op).not.toHaveProperty('records_idmsgpack');
  });

  it('chains fluently and returns the same op object', () => {
    const op = write.insert('tags', [{ name: 'gold' }]);
    expect(op.onConflictSelect(['name'])).toBe(op);
    expect(op.on_conflict).toEqual({ target: ['name'], action: 'select' });
  });

  it('empty target → TypeError (builder argument-validation convention)', () => {
    expect(() =>
      write.insert('tags', [{ name: 'x' }]).onConflictSelect([]),
    ).toThrow(TypeError);
    expect(() =>
      write.insert('tags', [{ name: 'x' }]).onConflictSelect([]),
    ).toThrow(/non-empty/);
  });

  it('duplicate target names → TypeError', () => {
    expect(() =>
      write
        .insert('tags', [{ name: 'x' }])
        .onConflictSelect(['name', 'name']),
    ).toThrow(/duplicate target field 'name'/);
  });

  // ── msgpack wire bytes (task #2197) ────────────────────────────────

  it('on_conflict round-trips through msgpack as exactly {target, action:"select"}', () => {
    const op = write
      .insert('tags', [{ name: 'gold' }])
      .onConflictSelect(['name']);
    const decoded = decode(encode(op)) as typeof op;
    expect(decoded).toEqual({
      insert_into: 'tags',
      values: [{ name: 'gold' }],
      on_conflict: { target: ['name'], action: 'select' },
    });
    // Exactly two keys on the wire inside on_conflict — no extra fields.
    expect(Object.keys(decoded.on_conflict ?? {}).sort()).toEqual([
      'action',
      'target',
    ]);
  });

  it('legacy insert (no onConflictSelect) encodes to the exact legacy byte vector', () => {
    // Hard-coded vector for write.insert('users', { name: 'Alice' }).
    // fixmap(2); "insert_into"; "users"; "values"; fixarray(1);
    // fixmap(1); "name"; "Alice" — no on_conflict key on the wire.
    expect(encode(write.insert('users', { name: 'Alice' }))).toEqual(
      new Uint8Array([
        0x82, // fixmap(2): {insert_into, values}
        0xab, 0x69, 0x6e, 0x73, 0x65, 0x72, 0x74, 0x5f, 0x69, 0x6e, 0x74,
        0x6f, // fixstr(11) "insert_into"
        0xa5, 0x75, 0x73, 0x65, 0x72, 0x73, // fixstr(5) "users"
        0xa6, 0x76, 0x61, 0x6c, 0x75, 0x65, 0x73, // fixstr(6) "values"
        0x91, // fixarray(1)
        0x81, // fixmap(1): {name}
        0xa4, 0x6e, 0x61, 0x6d, 0x65, // fixstr(4) "name"
        0xa5, 0x41, 0x6c, 0x69, 0x63, 0x65, // fixstr(5) "Alice"
      ]),
    );
  });
});

// ── update ───────────────────────────────────────────────────────────

describe('update', () => {
  it('.where().set() emits {update, where, set}; no select', () => {
    const op = write.update('users')
      .where(filter.eq('age', 30))
      .set({ age: 31 })
      .build();
    expect(op).toEqual({
      update: 'users',
      where: { op: 'eq', field: ['age'], value: 30 },
      set: { age: 31 },
    });
    expect(op).not.toHaveProperty('select');
  });

  it('without .where() omits where key', () => {
    const op = write.update('users').set({ active: true }).build();
    expect(op).toEqual({
      update: 'users',
      set: { active: true },
    });
    expect(op).not.toHaveProperty('where');
  });

  it('.returning("all", ["a"]) emits select with return_mode + fields', () => {
    const op = write.update('users')
      .set({ x: 1 })
      .returning('all', ['a'])
      .build();
    expect(op.select).toEqual({
      return_mode: 'all',
      fields: ['a'],
    });
  });

  it('.returning() with no args → select:{return_mode:"changed"} (always present)', () => {
    const op = write.update('users').set({ x: 1 }).returning().build();
    expect(op.select).toEqual({ return_mode: 'changed' });
    expect(op.select).not.toHaveProperty('fields');
  });

  it('.returning("unchanged") → return_mode:"unchanged"', () => {
    const op = write.update('users').set({ x: 1 }).returning('unchanged').build();
    expect(op.select).toEqual({ return_mode: 'unchanged' });
  });

  it('explicit repo → [repo, table] tuple', () => {
    const op = write.update('sessions', { repo: 'hot' }).set({ v: 2 }).build();
    expect(op.update).toEqual(['hot', 'sessions']);
  });

  it('throws on build without .set()', () => {
    expect(() => write.update('users').build()).toThrow(
      'update builder requires .set() before .build()',
    );
  });
});

// ── upsert (set) ─────────────────────────────────────────────────────

describe('upsert', () => {
  it('emits {set, key, value}', () => {
    const op = write.upsert('users', { id: 1 }, { name: 'Alice' });
    expect(op).toEqual({
      set: 'users',
      key: { id: 1 },
      value: { name: 'Alice' },
    });
  });

  it('explicit repo → tuple', () => {
    const op = write.upsert('kv', 'my-key', 'my-value', { repo: 'cache' });
    expect(op).toEqual({
      set: ['cache', 'kv'],
      key: 'my-key',
      value: 'my-value',
    });
  });
});

// ── del (delete) ─────────────────────────────────────────────────────

describe('del', () => {
  it('emits {delete_from, where}; where is always present', () => {
    const op = write.del('users', filter.eq('id', 42));
    expect(op).toEqual({
      delete_from: 'users',
      where: { op: 'eq', field: ['id'], value: 42 },
    });
  });

  it('explicit repo → tuple', () => {
    const op = write.del('sessions', filter.eq('token', 'abc'), { repo: 'hot' });
    expect(op.delete_from).toEqual(['hot', 'sessions']);
  });

  it('accepts complex filter (and / or)', () => {
    const op = write.del('users', filter.and(filter.eq('age', 30), filter.eq('status', 'inactive')));
    expect(op.where).toEqual({
      op: 'and',
      filters: [
        { op: 'eq', field: ['age'], value: 30 },
        { op: 'eq', field: ['status'], value: 'inactive' },
      ],
    });
  });

  it('opts.returning emits empty select (all fields)', () => {
    const op = write.del('users', filter.eq('id', 42), { returning: true });
    expect(op.select).toEqual({});
    expect(op.select).not.toHaveProperty('fields');
  });

  it('opts.returningFields emits select.fields projection', () => {
    const op = write.del('users', filter.eq('id', 42), {
      returningFields: ['id', 'name'],
    });
    expect(op.select).toEqual({ fields: ['id', 'name'] });
  });

  it('returningFields takes precedence over returning', () => {
    const op = write.del('users', filter.eq('id', 42), {
      returning: true,
      returningFields: ['id'],
    });
    expect(op.select).toEqual({ fields: ['id'] });
  });

  it('without returning opts omits select key', () => {
    const op = write.del('users', filter.eq('id', 42));
    expect(op).not.toHaveProperty('select');
  });
});

// ── computed-write parity (B6) ──────────────────────────────────────

describe('computed-write parity (filter.* inside write values)', () => {
  it('insert accepts filter.fn(...) as a field value', () => {
    const op = write.insert('events', { created_at: filter.fn('NOW') });
    expect(op).toEqual({
      insert_into: 'events',
      values: [{ created_at: { $fn: 'NOW' } }],
    });
  });

  it('insert mixes literals and computed expressions', () => {
    const op = write.insert('orders', {
      id: 42,
      created_at: filter.fn('NOW'),
      total: filter.ref('price'),
    });
    expect(op).toEqual({
      insert_into: 'orders',
      values: [
        {
          id: 42,
          created_at: { $fn: 'NOW' },
          total: { $ref: ['price'] },
        },
      ],
    });
  });

  it('insert accepts filter.queryRef(...) as a field value', () => {
    const op = write.insert('carts', {
      owner: filter.queryRef('@users', '[0].id'),
    });
    expect(op).toEqual({
      insert_into: 'carts',
      values: [{ owner: { $query: '@users', path: '[0].id' } }],
    });
  });

  it('insert accepts filter.expr(...) as a field value', () => {
    const op = write.insert('rows', {
      gross: filter.expr('add', [filter.ref('net'), filter.ref('tax')]),
    });
    expect(op).toEqual({
      insert_into: 'rows',
      values: [
        {
          gross: {
            $expr: {
              op: 'add',
              args: [{ $ref: ['net'] }, { $ref: ['tax'] }],
            },
          },
        },
      ],
    });
  });

  it('insert accepts filter.cond(...) as a field value', () => {
    const op = write.insert('rows', {
      band: filter.cond(filter.gt('x', 10), 'hi', 'lo'),
    });
    expect(op).toEqual({
      insert_into: 'rows',
      values: [
        {
          band: {
            $cond: {
              if: { op: 'gt', field: ['x'], value: 10 },
              then: 'hi',
              else: 'lo',
            },
          },
        },
      ],
    });
  });

  it('insert accepts filter.param(...) as a field value', () => {
    const op = write.insert('rows', { label: filter.param('p1') });
    expect(op).toEqual({
      insert_into: 'rows',
      values: [{ label: { $param: 'p1' } }],
    });
  });

  it('insert accepts filter.fn(name, args) complex variant', () => {
    const op = write.insert('rows', {
      v: filter.fn('SUBSTRING', [filter.ref('s'), 0, 3]),
    });
    expect(op).toEqual({
      insert_into: 'rows',
      values: [
        {
          v: {
            $fn: {
              name: 'SUBSTRING',
              args: [{ $ref: ['s'] }, 0, 3],
            },
          },
        },
      ],
    });
  });

  it('update().set({...}) accepts a computed $ref value', () => {
    const op = write.update('orders')
      .where(filter.eq('id', 7))
      .set({ total: filter.ref('subtotal') })
      .build();
    expect(op).toEqual({
      update: 'orders',
      where: { op: 'eq', field: ['id'], value: 7 },
      set: { total: { $ref: ['subtotal'] } },
    });
  });

  it('update().set({...}) mixes literal and computed', () => {
    const op = write.update('orders')
      .set({ updated_at: filter.fn('NOW'), flagged: true })
      .build();
    expect(op.set).toEqual({
      updated_at: { $fn: 'NOW' },
      flagged: true,
    });
  });

  it('upsert value accepts a computed expression', () => {
    const op = write.upsert('events', { id: 1 }, {
      stamped: filter.fn('NOW'),
    });
    expect(op).toEqual({
      set: 'events',
      key: { id: 1 },
      value: { stamped: { $fn: 'NOW' } },
    });
  });

  it('upsert key accepts a computed $query ref', () => {
    const op = write.upsert('kv', filter.queryRef('@ins', '[0].id'), 'v');
    expect(op).toEqual({
      set: 'kv',
      key: { $query: '@ins', path: '[0].id' },
      value: 'v',
    });
  });

  // ── literal regression (computed-write extension must not break literals) ──

  it('insert literal values still produce plain wire shapes', () => {
    const op = write.insert('users', { name: 'Alice', age: 30, active: true });
    expect(op).toEqual({
      insert_into: 'users',
      values: [{ name: 'Alice', age: 30, active: true }],
    });
  });

  it('update literal .set({...}) still produces plain wire shapes', () => {
    const op = write.update('users').set({ age: 31 }).build();
    expect(op).toEqual({
      update: 'users',
      set: { age: 31 },
    });
  });

  it('upsert literal values still produce plain wire shapes', () => {
    const op = write.upsert('users', { id: 1 }, { name: 'Alice' });
    expect(op).toEqual({
      set: 'users',
      key: { id: 1 },
      value: { name: 'Alice' },
    });
  });
});

// ── expectedVersion: number | bigint CAS guard (CR-B6) ───────────────

describe('UpdateBuilder.expectedVersion', () => {
  it('accepts a bigint and forwards the exact same bigint value (no narrowing)', () => {
    const bigVersion = 2n ** 60n;
    const op = write.update('users')
      .set({ x: 1 })
      .expectedVersion(bigVersion)
      .build();
    expect(op.expected_version).toBe(bigVersion);
    expect(typeof op.expected_version).toBe('bigint');
  });

  it('accepts a safe number unchanged (regression guard)', () => {
    const op = write.update('users')
      .set({ x: 1 })
      .expectedVersion(42)
      .build();
    expect(op.expected_version).toBe(42);
    expect(typeof op.expected_version).toBe('number');
  });

  it('throws TypeError on an unsafe number (Number.MAX_SAFE_INTEGER + 2)', () => {
    expect(() =>
      write.update('users')
        .set({ x: 1 })
        .expectedVersion(Number.MAX_SAFE_INTEGER + 2),
    ).toThrow(TypeError);
    expect(() =>
      write.update('users')
        .set({ x: 1 })
        .expectedVersion(Number.MAX_SAFE_INTEGER + 2),
    ).toThrow(/safe integer|precision/i);
  });

  it('throws TypeError on an unsafe number (2 ** 60)', () => {
    expect(() =>
      write.update('users').set({ x: 1 }).expectedVersion(2 ** 60),
    ).toThrow(TypeError);
  });
});

describe('del opts.expectedVersion', () => {
  it('accepts a bigint and forwards the exact same bigint value (no narrowing)', () => {
    const bigVersion = 2n ** 60n;
    const op = write.del('users', filter.eq('id', 1), {
      expectedVersion: bigVersion,
    });
    expect(op.expected_version).toBe(bigVersion);
    expect(typeof op.expected_version).toBe('bigint');
  });

  it('accepts a safe number unchanged (regression guard)', () => {
    const op = write.del('users', filter.eq('id', 1), {
      expectedVersion: 42,
    });
    expect(op.expected_version).toBe(42);
    expect(typeof op.expected_version).toBe('number');
  });

  it('throws TypeError on an unsafe number', () => {
    expect(() =>
      write.del('users', filter.eq('id', 1), {
        expectedVersion: Number.MAX_SAFE_INTEGER + 2,
      }),
    ).toThrow(TypeError);
    expect(() =>
      write.del('users', filter.eq('id', 1), {
        expectedVersion: 2 ** 60,
      }),
    ).toThrow(/safe integer|precision/i);
  });
});

// ── QueryResult.versions: type-level bigint acceptance (CR-B6) ───────

describe('QueryResult.versions type widening', () => {
  it('a versions array mixing number and bigint compiles and is usable', () => {
    // Type-level check: the real gate is `tsc --noEmit` passing on this
    // snippet, not a runtime assertion — see CR-B6 brief.
    const versions: import('../../../types/write/batch.js').QueryResult['versions'] = [
      1,
      2n ** 60n,
      42,
    ];
    expect(versions).toBeDefined();
    expect(versions).toHaveLength(3);
    expect(typeof versions![1]).toBe('bigint');
  });
});

// ── UpdateReturnMode values are lowercase strings ────────────────────

describe('UpdateReturnMode values', () => {
  it('all three modes are lowercase strings', () => {
    const modes: Array<import('../../../types/write/write.js').UpdateReturnMode> = [
      'all',
      'changed',
      'unchanged',
    ];
    for (const m of modes) {
      expect(typeof m).toBe('string');
      expect(m).toBe(m.toLowerCase());
    }
  });
});
