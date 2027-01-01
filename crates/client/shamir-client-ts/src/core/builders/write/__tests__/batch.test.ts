/**
 * Batch builder + response-type tests (vitest, NO server).
 *
 * PLATFORM-AGNOSTIC.
 */

import { describe, it, expect } from 'vitest';
import { encode, decode } from '@msgpack/msgpack';
import { Batch } from '../batch.js';
import { Query } from '../../read/query.js';
import { write } from '../write.js';
import { filter } from '../../read/filter.js';
import { Handle, RowRef } from '../handle.js';
import type {
  BatchResponse,
  BatchRequest,
  QueryResult,
} from '../../../types/write/batch.js';
import type { InsertOp } from '../../../types/write/write.js';
import type { ExplainPlan } from '../../../types/read/query.js';
import { cacheWith, execute, wire } from '../../../support/dictionary/numeric/__tests__/fixtures.js';

// ── minimal batch ───────────────────────────────────────────────────

describe('Batch — minimal build', () => {
  it('creates a minimal batch with a Query builder', () => {
    const req = Batch.create(1)
      .add('u', Query.from('users'))
      .build();

    expect(req.id).toBe(1);
    expect(req.queries).toEqual({
      u: { from: 'users' },
    });
    expect(req.transactional).toBeUndefined();
    expect(req.return_all).toBeUndefined();
    expect(req.name).toBeUndefined();
  });

  it('accepts a raw op object unchanged', () => {
    const req = Batch.create('batch-42')
      .add('ins', { insert_into: 'users', values: [{ name: 'Alice' }] })
      .build();

    expect(req.id).toBe('batch-42');
    expect(req.queries.ins).toEqual({
      insert_into: 'users',
      values: [{ name: 'Alice' }],
    });
  });

  it('defaults id to 1', () => {
    const req = Batch.create().add('q', Query.from('t')).build();
    expect(req.id).toBe(1);
  });
});

// ── return_result / after ────────────────────────────────────────────

describe('Batch — return_result and after options', () => {
  it('omits return_result by default (true)', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .build();
    expect(req.queries.u.return_result).toBeUndefined();
  });

  it('emits return_result: false when opts.returnResult === false', () => {
    const req = Batch.create()
      .add('u', Query.from('users'), { returnResult: false })
      .build();
    expect(req.queries.u.return_result).toBe(false);
  });

  it('emits after when non-empty', () => {
    const req = Batch.create()
      .add('a', Query.from('users'))
      .add('b', Query.from('orders'), { after: ['a'] })
      .build();
    expect(req.queries.b.after).toEqual(['a']);
  });

  it('omits after when empty array', () => {
    const req = Batch.create()
      .add('a', Query.from('users'), { after: [] })
      .build();
    expect(req.queries.a.after).toBeUndefined();
  });
});

// ── transactional ───────────────────────────────────────────────────

describe('Batch — transactional', () => {
  it('transactional with isolation', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .transactional('serializable')
      .build();
    expect(req.transactional).toBe(true);
    expect(req.isolation).toBe('serializable');
  });

  it('transactional without isolation', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .transactional()
      .build();
    expect(req.transactional).toBe(true);
    expect(req.isolation).toBeUndefined();
  });

  it('transactional with pessimistic isolation', () => {
    expect(Batch.create().add('u', Query.from('users')).transactional('pessimistic').build().isolation)
      .toBe('pessimistic');
  });

  it('rejects unsupported isolation at compile time', () => {
    const batch = Batch.create();
    // @ts-expect-error not a supported isolation level
    batch.transactional('read_uncommitted');
  });
  it('omits transactional when not set', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .build();
    expect(req.transactional).toBeUndefined();
  });

  it('a later no-arg transactional() call does not clear a previously-set isolation', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .transactional('serializable')
      .transactional()
      .build();
    expect(req.transactional).toBe(true);
    expect(req.isolation).toBe('serializable');
  });
});

// ── durability / name / returnOnly / limits ─────────────────────────

describe('Batch — durability, name, returnOnly, limits', () => {
  it('durability("synced") emits durability field', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .durability('synced')
      .build();
    expect(req.durability).toBe('synced');
  });

  it('indexVisibility emits index_visibility', () => {
    const req = Batch.create().add('u', Query.from('users'))
      .indexVisibility('async').build();
    expect(req.index_visibility).toBe('async');
  });

  it('rejects removed durability option at compile time', () => {
    const batch = Batch.create();
    // @ts-expect-error async_index is no longer a durability level
    batch.durability('async_index');
  });

  it('name emits name field', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .name('b')
      .build();
    expect(req.name).toBe('b');
  });

  it('returnOnly emits return_only array', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .add('o', Query.from('orders'))
      .returnOnly(['u'])
      .build();
    expect(req.return_only).toEqual(['u']);
  });

  it('limits fills missing fields with defaults (full 6-field Rust BatchLimits parity)', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .limits({ max_queries: 20 })
      .build();
    // Exact 6-field shape mirroring Rust `BatchLimits::default()` — a
    // missing field here would have caused the old bug to pass silently
    // (server rejects the whole batch with
    // `invalid_request: missing field '<name>'` on servers built before
    // #662's `#[serde(default)]` fix, and drifts from Rust's default value
    // on newer ones).
    expect(req.limits).toEqual({
      max_queries: 20,
      max_dependency_depth: 10,
      max_execution_time_secs: 30,
      max_result_size: 10_485_760,
      max_nesting_depth: 4,
      max_iterations: 1000,
    });
    // Precise key-set check: catches a future 7th field drift too.
    expect(Object.keys(req.limits!).sort()).toEqual([
      'max_dependency_depth',
      'max_execution_time_secs',
      'max_iterations',
      'max_nesting_depth',
      'max_queries',
      'max_result_size',
    ]);
  });

  it('limits round-trips through JSON with all 6 fields present', () => {
    // This is the regression test that would have caught CRIT-8 pre-fix:
    // the server deserialises `BatchLimits` with all-fields-required
    // serde semantics, so every field must survive a JSON encode/decode.
    const req = Batch.create()
      .add('u', Query.from('users'))
      .limits({ max_queries: 20 })
      .build();
    const decoded = JSON.parse(JSON.stringify(req));
    expect(decoded.limits).toEqual({
      max_queries: 20,
      max_dependency_depth: 10,
      max_execution_time_secs: 30,
      max_result_size: 10_485_760,
      max_nesting_depth: 4,
      max_iterations: 1000,
    });
    expect(Object.keys(decoded.limits)).toHaveLength(6);
  });

  it('limits honours an explicit max_execution_time_secs override', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .limits({ max_execution_time_secs: 90 })
      .build();
    expect(req.limits?.max_execution_time_secs).toBe(90);
  });

  it('limits honours an explicit max_iterations override (#662)', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .limits({ max_iterations: 5 })
      .build();
    expect(req.limits?.max_iterations).toBe(5);
  });

  it('limits honours an explicit max_nesting_depth override', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .limits({ max_nesting_depth: 0 })
      .build();
    expect(req.limits?.max_nesting_depth).toBe(0);
  });

  it('omits fields when not set', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .build();
    expect(req.durability).toBeUndefined();
    expect(req.name).toBeUndefined();
    expect(req.return_only).toBeUndefined();
    expect(req.limits).toBeUndefined();
  });
});

// ── returnAll ───────────────────────────────────────────────────────

describe('Batch — returnAll', () => {
  it('omits return_all when unset', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .build();
    expect(req.return_all).toBeUndefined();
  });

  it('emits an explicit return_all value on the numeric wire', () => {
    const wireBatch = (returnAll: boolean) => {
      const batch = Batch.create().add('u', Query.from('users')).returnAll(returnAll).build();
      const request = { ...execute(batch.queries), batch };
      return wire(request, cacheWith([]))['batch'] as Record<string, unknown>;
    };

    expect(wireBatch(true)['return_all']).toBe(true);
    expect(wireBatch(false)['return_all']).toBe(false);
  });

  it('leaves the unset return_all numeric-wire behavior unchanged', () => {
    const batch = Batch.create().add('u', Query.from('users')).build();
    expect(batch.return_all).toBeUndefined();
    const request = { ...execute(batch.queries), batch };
    expect((wire(request, cacheWith([]))['batch'] as Record<string, unknown>)['return_all']).toBe(false);
  });

  it('emits return_all: false when explicitly requested', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .returnAll(false)
      .build();
    expect(req.return_all).toBe(false);
  });
});

// ── insert helper interop ───────────────────────────────────────────

describe('Batch — insert helper interop', () => {
  it('accepts an InsertOp from the write helper', () => {
    const req = Batch.create()
      .add('ins', write.insert('users', [{ name: 'Alice' }]))
      .build();
    expect(req.queries.ins).toEqual({
      insert_into: 'users',
      values: [{ name: 'Alice' }],
    });
  });
});

// ── subBatch ─────────────────────────────────────────────────────────

describe('Batch — subBatch', () => {
  it('produces { batch, bind } wire shape', () => {
    const inner = Batch.create('inner')
      .add('item', Query.from('items'))
      .build();

    const req = Batch.create('f')
      .add('user', Query.from('users').where(filter.eq('id', 'u1')))
      .subBatch('proc', inner, {
        bind: { uid: filter.queryRef('@user', '[0].id') },
      })
      .build();

    expect(req.queries.proc).toEqual({
      batch: inner,
      bind: { uid: { $query: '@user', path: '[0].id' } },
    });
  });

  it('subBatch omits empty bind', () => {
    const inner = Batch.create('inner')
      .add('item', Query.from('items'))
      .build();

    const req = Batch.create('f')
      .subBatch('proc', inner, { bind: {} })
      .build();

    const entry = req.queries.proc as { batch: BatchRequest; bind?: unknown };
    expect(entry.batch).toEqual(inner);
    expect(entry.bind).toBeUndefined();
  });

  it('subBatch accepts a raw BatchRequest (not a Batch instance)', () => {
    const rawBatch: BatchRequest = {
      id: 'raw',
      queries: {
        q: { from: 'items' },
      },
    };

    const req = Batch.create('outer')
      .subBatch('nested', rawBatch, {
        bind: { x: filter.param('uid') },
      })
      .build();

    expect(req.queries.nested).toEqual({
      batch: rawBatch,
      bind: { x: { $param: 'uid' } },
    });
  });

  it('subBatch accepts a Batch instance and calls .build()', () => {
    const innerBuilder = Batch.create('b')
      .add('q', Query.from('orders'));

    const req = Batch.create('outer')
      .subBatch('child', innerBuilder)
      .build();

    const entry = req.queries.child as { batch: BatchRequest };
    expect(entry.batch).toEqual(innerBuilder.build());
  });

  it('subBatch respects returnResult and after opts', () => {
    const inner = Batch.create('i').add('q', Query.from('t')).build();

    const req = Batch.create('o')
      .add('a', Query.from('users'))
      .subBatch('x', inner, { returnResult: false, after: ['a'] })
      .build();

    expect(req.queries.x.return_result).toBe(false);
    expect(req.queries.x.after).toEqual(['a']);
  });
});

// ── forEach ──────────────────────────────────────────────────────────

describe('Batch — forEach', () => {
  it('produces { over, bind_row, for_each } wire shape with a literal-array over', () => {
    const inner = Batch.create('inner')
      .add('item', Query.from('items'))
      .build();

    const req = Batch.create('f')
      .forEach('loop', [1, 2], 'row', inner)
      .build();

    expect(req.queries.loop).toEqual({
      over: [1, 2],
      bind_row: 'row',
      for_each: inner,
    });
  });

  it('accepts a $query-ref over', () => {
    const inner = Batch.create('inner').add('q', Query.from('t')).build();

    const req = Batch.create('f')
      .add('orders', Query.from('orders'))
      .forEach('loop', filter.queryRef('@orders', '[].id'), 'row', inner)
      .build();

    expect(req.queries.loop).toEqual({
      over: { $query: '@orders', path: '[].id' },
      bind_row: 'row',
      for_each: inner,
    });
  });

  it('accepts an $fn-call over', () => {
    const inner = Batch.create('inner').add('q', Query.from('t')).build();

    const req = Batch.create('f')
      .forEach('loop', filter.fn('RANGE', [0, 10]), 'row', inner)
      .build();

    expect(req.queries.loop).toEqual({
      over: { $fn: { name: 'RANGE', args: [0, 10] } },
      bind_row: 'row',
      for_each: inner,
    });
  });

  it('accepts a Batch instance and calls .build()', () => {
    const innerBuilder = Batch.create('b').add('q', Query.from('orders'));

    const req = Batch.create('outer')
      .forEach('loop', [1], 'row', innerBuilder)
      .build();

    const entry = req.queries.loop as { for_each: BatchRequest };
    expect(entry.for_each).toEqual(innerBuilder.build());
  });

  it('respects returnResult and after opts', () => {
    const inner = Batch.create('i').add('q', Query.from('t')).build();

    const req = Batch.create('o')
      .add('a', Query.from('users'))
      .forEach('loop', [1], 'row', inner, { returnResult: false, after: ['a'] })
      .build();

    expect(req.queries.loop.return_result).toBe(false);
    expect(req.queries.loop.after).toEqual(['a']);
  });

  it('wire round-trip: entry carries over/bind_row/for_each at top level, not nested under batch', () => {
    const inner = Batch.create('inner').add('q', Query.from('t')).build();

    const req = Batch.create('f').forEach('loop', [1, 2], 'row', inner).build();
    const json = JSON.parse(JSON.stringify(req));

    expect(json.queries.loop.over).toEqual([1, 2]);
    expect(json.queries.loop.bind_row).toBe('row');
    expect(json.queries.loop.for_each).toEqual(inner);
    expect(json.queries.loop.batch).toBeUndefined();
  });

  it('validates $query refs inside over', () => {
    const inner = Batch.create('inner').add('q', Query.from('t')).build();

    expect(() =>
      Batch.create('f')
        .forEach('loop', filter.queryRef('@missing', '[].id'), 'row', inner)
        .build(),
    ).toThrow(/unknown \$query alias 'missing'/);
  });
});

// ── response type smoke test ────────────────────────────────────────

describe('Batch — response type smoke', () => {
  it('BatchResponse shape is accessible', () => {
    const resp: BatchResponse = {
      id: 1,
      results: {
        u: {
          records: [{ id: 1, name: 'Alice' }],
          stats: {
            index_used: null,
            records_scanned: 1,
            records_returned: 1,
            execution_time_us: 42,
          },
        },
      },
      execution_plan: [['u']],
      execution_time_us: 100,
      transaction: {
        tx_id: 7n,
        status: 'committed',
        visibility: { state: 'visible' },
        snapshot_version: 5n,
        commit_version: 6n,
        materialized: true,
      },
    };

    expect(resp.results.u.records).toEqual([{ id: 1, name: 'Alice' }]);
    expect(resp.execution_plan).toEqual([['u']]);
    expect(resp.transaction?.status).toBe('committed');
  });

  it('BatchResponse without transaction', () => {
    const resp: BatchResponse = {
      id: 'b-99',
      results: {},
      execution_plan: [],
      execution_time_us: 0,
    };
    expect(resp.transaction).toBeUndefined();
    expect(resp.results).toEqual({});
  });
});

// ── G3: typed Handle / RowRef ───────────────────────────────────────

describe('Batch — Handle / RowRef (G3)', () => {
  it('handle() returns a Handle for a registered alias', () => {
    const b = Batch.create().add('u', Query.from('users'));
    const h = b.handle('u');
    expect(h).toBeInstanceOf(Handle);
  });

  it('ref() is an alias for handle()', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(b.ref('u')).toBeInstanceOf(Handle);
  });

  it('handle() throws for an unregistered alias', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(() => b.handle('nope')).toThrow(/not registered/);
  });

  it('handle() does not break add() chaining', () => {
    // add() still returns this; handle() is a separate accessor.
    const b = Batch.create()
      .add('u', Query.from('users'))
      .add('o', Query.from('orders'));
    expect(b.handle('u').column('id')).toEqual({ $query: 'u', path: '[].id' });
  });

  it('Handle.column(field) → $query path "[].field"', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(b.handle('u').column('id')).toEqual({ $query: 'u', path: '[].id' });
  });

  it('Handle.column(nested) → "[].a.b"', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(b.handle('u').column(['addr', 'city'])).toEqual({
      $query: 'u',
      path: '[].addr.city',
    });
  });

  it('Handle.row(i) returns a RowRef', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(b.handle('u').row(2)).toBeInstanceOf(RowRef);
  });

  it('Handle.first() = row(0)', () => {
    const b = Batch.create().add('u', Query.from('users'));
    const first = b.handle('u').first();
    expect(first.field('id')).toEqual({ $query: 'u', path: '[0].id' });
  });

  it('Handle.all() → bare $query ref (no path)', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(b.handle('u').all()).toEqual({ $query: 'u' });
  });

  it('RowRef.field(f) → "[i].field"', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(b.handle('u').row(3).field('name')).toEqual({
      $query: 'u',
      path: '[3].name',
    });
  });

  it('RowRef.field(nested) → "[i].a.b"', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(b.handle('u').row(1).field(['profile', 'age'])).toEqual({
      $query: 'u',
      path: '[1].profile.age',
    });
  });

  it('RowRef.get() → "[i]"', () => {
    const b = Batch.create().add('u', Query.from('users'));
    expect(b.handle('u').row(5).get()).toEqual({ $query: 'u', path: '[5]' });
  });

  it('Handle.column() wires into a downstream query filter', () => {
    // Real usage: build the batch in two steps so the Handle is materialised
    // before the downstream query references it.
    const step1 = Batch.create().add('u', Query.from('users'));
    const userIds = step1.handle('u').column('id');
    const b = step1
      .add('o', Query.from('orders').where(filter.eq('user_id', userIds)))
      .build();
    expect((b.queries.o as { where: unknown }).where).toEqual({
      op: 'eq',
      field: ['user_id'],
      value: { $query: 'u', path: '[].id' },
    });
  });
});

// ── G4: tryBuild validation ─────────────────────────────────────────

describe('Batch — tryBuild (G4)', () => {
  it('returns the built request on success (same shape as build)', () => {
    const b = Batch.create()
      .add('u', Query.from('users'))
      .add(
        'o',
        Query.from('orders').where(filter.eq('user_id', filter.queryRef('u', '[].id'))),
        { after: ['u'] },
      );
    const req = b.tryBuild();
    expect((req.queries.o as { where: unknown }).where).toEqual({
      op: 'eq',
      field: ['user_id'],
      value: { $query: 'u', path: '[].id' },
    });
    expect(req.queries.o.after).toEqual(['u']);
  });

  it('throws when a $query ref points to an undeclared alias', () => {
    const b = Batch.create().add(
      'o',
      Query.from('orders').where(filter.eq('user_id', filter.queryRef('ghost', '[].id'))),
    );
    expect(() => b.tryBuild()).toThrow(/unknown \$query alias 'ghost'/);
  });

  it('throws when an after-dep names an undeclared alias', () => {
    const b = Batch.create().add('o', Query.from('orders'), { after: ['nope'] });
    expect(() => b.tryBuild()).toThrow(/after-dependency 'nope'/);
  });

  it('validates $query refs nested inside and/or groups', () => {
    const b = Batch.create().add(
      'o',
      Query.from('orders').where(
        filter.and(
          filter.eq('status', 'open'),
          filter.eq('uid', filter.queryRef('missing')),
        ),
      ),
    );
    expect(() => b.tryBuild()).toThrow(/unknown \$query alias 'missing'/);
  });

  it('validates $query refs inside SubBatchOp.bind', () => {
    const inner = Batch.create('inner').add('q', Query.from('items')).build();
    const b = Batch.create().subBatch('proc', inner, {
      bind: { uid: filter.queryRef('undeclared', '[0].id') },
    });
    expect(() => b.tryBuild()).toThrow(/unknown \$query alias 'undeclared'/);
  });

  it('build() now validates too (project has not shipped; no back-compat to preserve)', () => {
    const b = Batch.create().add(
      'o',
      Query.from('orders').where(filter.eq('uid', filter.queryRef('ghost'))),
    );
    expect(() => b.build()).toThrow(/unknown \$query alias 'ghost'/);
  });

  it('succeeds with no refs and no after deps', () => {
    const b = Batch.create()
      .add('a', Query.from('users'))
      .add('b', Query.from('orders'));
    expect(b.tryBuild().queries).toEqual({
      a: { from: 'users' },
      b: { from: 'orders' },
    });
  });

  it('normalizes a leading @ in after-deps before comparing to declared aliases', () => {
    const b = Batch.create()
      .add('a', Query.from('users'))
      .add('b', Query.from('orders'), { after: ['@a'] });
    // '@a' normalizes to 'a', which IS declared — must not throw.
    expect(() => b.tryBuild()).not.toThrow();
    expect(b.tryBuild().queries.b.after).toEqual(['@a']);
  });

  it('rejects an after-dep carrying a value-path tail (bracket form)', () => {
    const b = Batch.create()
      .add('a', Query.from('users'))
      .add('b', Query.from('orders'), { after: ['a[0].id'] });
    expect(() => b.tryBuild()).toThrow(/value-path tail/);
  });

  it('rejects an after-dep carrying a value-path tail (dot form)', () => {
    const b = Batch.create()
      .add('a', Query.from('users'))
      .add('b', Query.from('orders'), { after: ['@a.id'] });
    expect(() => b.tryBuild()).toThrow(/value-path tail/);
  });
});

// ── Finding 1.3: wire-type drift ─────────────────────────────────────

describe('Finding 1.3 — wire-type drift fixes', () => {
  it('records_idmsgpack is typed on InsertOp (per-op), not on BatchRequest', () => {
    // Correct home: InsertOp (Rust write/types.rs::InsertOp.records_idmsgpack).
    const op: InsertOp = {
      insert_into: 'users',
      values: [],
      records_idmsgpack: [new Uint8Array([1, 2, 3])],
    };
    expect(op.records_idmsgpack?.[0]).toBeInstanceOf(Uint8Array);

    // And it is NO LONGER a batch-level field: a BatchRequest carrying it must
    // fail to type-check. `@ts-expect-error` turns a regression (re-adding the
    // batch-level field) into a compile error.
    const req: BatchRequest = {
      id: 1,
      queries: {},
      // @ts-expect-error records_idmsgpack is per-op, not batch-level
      records_idmsgpack: [new Uint8Array([9])],
    };
    expect(req.id).toBe(1);
  });

  it('QueryResult carries an optional explain plan (Finding 1.3)', () => {
    const plan: ExplainPlan = {
      plan_type: 'IndexScan',
      index_used: 'users_by_status',
      estimated_rows: 42,
    };
    const result: QueryResult = { records: [], explain: plan };
    expect(result.explain?.plan_type).toBe('IndexScan');
    expect(result.explain?.index_used).toBe('users_by_status');

    // A result without explain is still valid (skip-if-none).
    const bare: QueryResult = { records: [] };
    expect(bare.explain).toBeUndefined();
  });

  it('QueryResult carries an optional skipped flag (Epic03/B, #645)', () => {
    // Type-check: `skipped` is assignable without a compile error, and a
    // `QueryResult` omitting it (the common case — most ops run) is still
    // valid, mirroring the Rust side's `skip_serializing_if` default-omit.
    const ran: QueryResult = { records: [] };
    expect(ran.skipped).toBeUndefined();

    // Wire round-trip: a server response never sends `skipped: false` (it's
    // skip_serializing_if-omitted), but DOES send `skipped: true` for a
    // cascade-skipped alias. Encode a raw msgpack payload shaped like the
    // real wire (no builder involved — this is the server's serialization,
    // not the client's) and confirm it decodes into a `QueryResult` that
    // exposes `.skipped === true`.
    const wire = encode({ records: [], skipped: true });
    const decoded = decode(wire) as QueryResult;
    expect(decoded.skipped).toBe(true);
    expect(decoded.records).toEqual([]);
  });
});

// ── when / switchCase (Epic03/C, #646) ──────────────────────────────

describe('Batch — when (conditional execution guard)', () => {
  it('omits when by default', () => {
    const req = Batch.create()
      .add('u', Query.from('users'))
      .build();
    expect(req.queries.u.when).toBeUndefined();
  });

  it('emits when when provided via opts', () => {
    const cond = filter.eq('active', true);
    const req = Batch.create()
      .add('maybe', write.insert('users', { name: 'Alice' }), {
        when: cond,
      })
      .build();
    expect(req.queries.maybe.when).toEqual(cond);
  });

  it('omits abort_on_skip unless explicitly enabled', () => {
    const absent = Batch.create()
      .add('maybe', write.insert('users', { name: 'Alice' }))
      .build();
    const disabled = Batch.create()
      .add('maybe', write.insert('users', { name: 'Alice' }), {
        abortOnSkip: false,
      })
      .build();
    const enabled = Batch.create()
      .add('maybe', write.insert('users', { name: 'Alice' }), {
        when: filter.valueEq(1, 1),
        abortOnSkip: true,
      })
      .build();

    expect(absent.queries.maybe.abort_on_skip).toBeUndefined();
    expect(disabled.queries.maybe.abort_on_skip).toBeUndefined();
    expect(enabled.queries.maybe.abort_on_skip).toBe(true);
  });

  it('when may carry a $query ref to another declared alias', () => {
    const req = Batch.create()
      .add('flag', Query.from('flags'))
      .add(
        'maybe',
        write.insert('users', { name: 'Alice' }),
        { when: filter.eq('x', filter.queryRef('flag', '[0].active')) },
      )
      .build();
    expect(req.queries.maybe.when).toEqual({
      op: 'eq',
      field: ['x'],
      value: { $query: 'flag', path: '[0].active' },
    });
    // Must not throw — $query ref inside `when` resolves to a declared alias.
    expect(() => req).not.toThrow();
  });

  it('tryBuild rejects a when referencing an unknown alias', () => {
    expect(() =>
      Batch.create()
        .add('maybe', write.insert('users', { name: 'Alice' }), {
          when: filter.eq('x', filter.queryRef('nonexistent')),
        })
        .build(),
    ).toThrow(/unknown \$query alias 'nonexistent'/);
  });

  it('does not reject a when referencing its own (declared) alias — TS validator checks alias declaration, not self-reference (matches existing `where`/`after` behavior)', () => {
    // The TS build() validator only checks "is this alias declared", same as
    // its existing `where`/`after` checks — it does not special-case a
    // self-reference the way the Rust builder's `try_build()` does. Since
    // `maybe` IS declared, this does not throw.
    expect(() =>
      Batch.create()
        .add('maybe', write.insert('users', { name: 'Alice' }), {
          when: filter.eq('x', filter.queryRef('maybe')),
        })
        .build(),
    ).not.toThrow();
  });
});

describe('Batch — switchCase (multi-branch conditional dispatch)', () => {
  it('generates complementary when filters for two cases and a default', () => {
    const case1 = filter.eq('tier', 'vip');
    const case2 = filter.eq('tier', 'regular');

    const req = Batch.create()
      .switchCase(
        [
          { alias: 'vip_email', condition: case1, op: write.insert('emails', { kind: 'vip' }) },
          { alias: 'regular_email', condition: case2, op: write.insert('emails', { kind: 'regular' }) },
        ],
        { alias: 'newbie_email', op: write.insert('emails', { kind: 'newbie' }) },
      )
      .build();

    expect(req.queries.vip_email.when).toEqual(case1);
    expect(req.queries.regular_email.when).toEqual({
      op: 'and',
      filters: [{ op: 'not', filter: case1 }, case2],
    });
    expect(req.queries.newbie_email.when).toEqual({
      op: 'not',
      filter: { op: 'or', filters: [case1, case2] },
    });
  });

  it('single case plus default generates simple complementary guards', () => {
    const case1 = filter.eq('active', true);

    const req = Batch.create()
      .switchCase(
        [{ alias: 'when_active', condition: case1, op: write.insert('log', { msg: 'active' }) }],
        { alias: 'when_inactive', op: write.insert('log', { msg: 'inactive' }) },
      )
      .build();

    expect(req.queries.when_active.when).toEqual(case1);
    expect(req.queries.when_inactive.when).toEqual({
      op: 'not',
      filter: { op: 'or', filters: [case1] },
    });
  });

  it('switchCase entries participate in build() validation', () => {
    expect(() =>
      Batch.create()
        .switchCase(
          [
            {
              alias: 'when_active',
              condition: filter.eq('active', true),
              op: write.insert('emails', { kind: 'active' }),
            },
          ],
          { alias: 'when_inactive', op: write.insert('emails', { kind: 'inactive' }) },
        )
        .build(),
    ).not.toThrow();
  });
});

describe('Batch: one alias, one operation', () => {
  const read = Query.from('t');

  it('refuses the same alias twice, also with @, and names it', () => {
    for (const second of ['a', '@a']) {
      expect(() => Batch.create().add('a', read).add(second, read)).toThrow(/"a"/);
    }
    expect(() => Batch.create().add('a', read).subBatch('a', Batch.create())).toThrow(/"a"/);
    expect(() => Batch.create().add('a', read).forEach('a', [1], 'r', Batch.create())).toThrow(/"a"/);
  });

  it('refuses __proto__, which the wire object would not keep', () => {
    expect(() => Batch.create().add('__proto__', read)).toThrow(/__proto__/);
  });
});
