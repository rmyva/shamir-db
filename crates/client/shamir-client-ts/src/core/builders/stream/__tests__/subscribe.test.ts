/**
 * Subscribe-builder wire-shape tests.
 */

import { describe, it, expect } from 'vitest';
import { subscribe, unsubscribeOp } from '../subscribe.js';
import { eq, exists } from '../../read/filter.js';
import { call } from '../../write/call.js';
import { Batch } from '../../write/batch.js';
import { Query } from '../../read/query.js';

describe('subscribe', () => {
  it('a source without a store is of the main repo', () => {
    expect(subscribe({ table: 'items' }).subscribe[0]!.table).toBe('items');
  });

  it('single source with filter callback → correct wire shape', () => {
    const op = subscribe({
      store: 'main',
      table: 'messages',
      where: (f) => f.eq('thread_id', 42),
    });
    expect(op).toEqual({
      subscribe: [
        {
          table: 'messages',
          events: 'all',
          filter: { op: 'eq', field: ['thread_id'], value: 42 },
        },
      ],
    });
  });

  it('single source with filter literal → same wire shape', () => {
    const op = subscribe({
      store: 'main',
      table: 'messages',
      where: eq('thread_id', 42),
    });
    expect(op).toEqual({
      subscribe: [
        {
          table: 'messages',
          events: 'all',
          filter: { op: 'eq', field: ['thread_id'], value: 42 },
        },
      ],
    });
  });

  it('non-main repo emits [repo, table] tuple', () => {
    const op = subscribe({
      store: 'hot',
      table: 'sessions',
      where: eq('x', 1),
    });
    expect(op.subscribe[0].table).toEqual(['hot', 'sessions']);
  });

  it('multiple sources in one subscribe', () => {
    const op = subscribe([
      { store: 'main', table: 'messages', where: eq('x', 1) },
      { store: 'main', table: 'users', where: exists('online') },
    ]);
    expect(op.subscribe).toHaveLength(2);
    expect(op.subscribe[0].table).toBe('messages');
    expect(op.subscribe[1].table).toBe('users');
  });

  it('on: ["put"] maps to EventMask "put"', () => {
    const op = subscribe({
      store: 'main',
      table: 't',
      where: eq('a', 1),
      on: ['put'],
    });
    expect(op.subscribe[0].events).toBe('put');
  });

  it('on: ["any"] maps to EventMask "all"', () => {
    const op = subscribe({
      store: 'main',
      table: 't',
      where: eq('a', 1),
      on: ['any'],
    });
    expect(op.subscribe[0].events).toBe('all');
  });

  it('on: ["put", "delete"] maps to "all"', () => {
    const op = subscribe({
      store: 'main',
      table: 't',
      where: eq('a', 1),
      on: ['put', 'delete'],
    });
    expect(op.subscribe[0].events).toBe('all');
  });

  it('handle callback produces externally-tagged batch deliver', () => {
    const op = subscribe({
      store: 'main',
      table: 'messages',
      where: eq('x', 1),
      handle: (b) => b.add('inner', Query.from('threads')),
    });
    expect(op.deliver).toBeDefined();
    const d = op.deliver as { batch: { batch: object } };
    expect(d.batch).toBeDefined();
    expect(d.batch.batch).toHaveProperty('queries');
  });

  it('handle with bind threads bindings', () => {
    const op = subscribe({
      store: 'main',
      table: 'messages',
      where: eq('x', 1),
      handle: (b) => b.add('inner', Query.from('threads')),
      bind: { tid: 42 },
    });
    const d = op.deliver as { batch: { batch: object; bind: Record<string, unknown> } };
    expect(d.batch.bind).toEqual({ tid: 42 });
  });

  it('deliver: "keys" produces bare string "keys"', () => {
    const op = subscribe({
      store: 'main',
      table: 'users',
      where: exists('online'),
      deliver: 'keys',
    });
    expect(op.deliver).toBe('keys');
  });

  it('no filter omits filter field', () => {
    const op = subscribe({ store: 'main', table: 't' });
    expect(op.subscribe[0].filter).toBeUndefined();
  });

  it('initial: true flag propagates', () => {
    const op = subscribe(
      { store: 'main', table: 't', where: eq('a', 1) },
      { initial: true },
    );
    expect(op.initial).toBe(true);
  });

  it('throws when sources disagree on deliver mode', () => {
    expect(() =>
      subscribe([
        { store: 'main', table: 'a', deliver: 'keys' },
        { store: 'main', table: 'b', deliver: 'records' },
      ]),
    ).toThrow(/conflicting deliver/);
  });

  it('accepts multiple sources that agree on deliver mode', () => {
    const op = subscribe([
      { store: 'main', table: 'a', deliver: 'keys' },
      { store: 'main', table: 'b', deliver: 'keys' },
    ]);
    expect(op.deliver).toBe('keys');
    expect(op.subscribe).toHaveLength(2);
  });

  it('fromVersion propagates as from_version', () => {
    const op = subscribe(
      { store: 'main', table: 't', where: eq('a', 1) },
      { fromVersion: 99 },
    );
    expect(op.from_version).toBe(99);
  });

  it('incarnations is written only when asked', () => {
    const source = { store: 'main', table: 't' };
    expect(subscribe(source)).not.toHaveProperty('incarnations');
    expect(subscribe(source, { incarnations: true }).incarnations).toBe(true);
  });

  // ── G6: deliverCall ──────────────────────────────────────────────

  it('call option produces externally-tagged { call: CallOp } deliver', () => {
    const op = subscribe({
      store: 'main',
      table: 'messages',
      where: eq('x', 1),
      call: call('notify', ['body']),
    });
    expect(op.deliver).toEqual({
      call: {
        call: 'notify',
        repo: 'main',
        params: ['body'],
      },
    });
  });

  it('call with no params omits params field', () => {
    const op = subscribe({
      store: 'main',
      table: 't',
      call: call('ping'),
    });
    expect(op.deliver).toEqual({ call: { call: 'ping', repo: 'main' } });
  });

  it('call in custom repo is carried through', () => {
    const op = subscribe({
      store: 'main',
      table: 't',
      call: call('fn', [], { repo: 'analytics' }),
    });
    expect(op.deliver).toEqual({ call: { call: 'fn', repo: 'analytics' } });
  });

  it('call + deliver on same source throws (mutual exclusion)', () => {
    expect(() =>
      subscribe({
        store: 'main',
        table: 't',
        deliver: 'records',
        call: call('fn'),
      }),
    ).toThrow(/mutually exclusive/);
  });

  it('call + handle on same source throws (mutual exclusion)', () => {
    expect(() =>
      subscribe({
        store: 'main',
        table: 't',
        handle: (b) => b.add('i', Query.from('x')),
        call: call('fn'),
      }),
    ).toThrow(/mutually exclusive/);
  });

  it('call across sources that agree is allowed', () => {
    const op = subscribe([
      { store: 'main', table: 'a', call: call('fn') },
      { store: 'main', table: 'b', call: call('fn') },
    ]);
    expect(op.deliver).toEqual({ call: { call: 'fn', repo: 'main' } });
  });

  it('call vs deliver across sources conflicts', () => {
    expect(() =>
      subscribe([
        { store: 'main', table: 'a', call: call('fn') },
        { store: 'main', table: 'b', deliver: 'keys' },
      ]),
    ).toThrow(/conflicting deliver\/handle\/call/);
  });
});

describe('unsubscribeOp', () => {
  it('produces { unsubscribe: 42 }', () => {
    expect(unsubscribeOp(42)).toEqual({ unsubscribe: 42 });
  });
});

describe('subscribe: nothing is ignored', () => {
  it('refuses bind without handle', () => {
    expect(() => subscribe({ table: 't', bind: { a: 1 } })).toThrow(/bind/);
    expect(() => subscribe({ table: 't', deliver: 'keys', bind: { a: 1 } })).toThrow(/bind/);
  });

  it('refuses a delivery mode that one of several sources does not name', () => {
    expect(() => subscribe([{ table: 'a', deliver: 'keys' }, { table: 'b' }])).toThrow(/deliver/);
    // 'records' is the default: nothing is lost.
    expect(subscribe([{ table: 'a', deliver: 'records' }, { table: 'b' }]).deliver).toBe('records');
  });

  it('takes a bigint in a delivery call', () => {
    const op = subscribe({ table: 't', call: { call: 'f', repo: 'main', params: [(1n << 60n) as never] } });
    expect(op.deliver).toEqual({ call: { call: 'f', repo: 'main', params: [1n << 60n] } });
  });
});
