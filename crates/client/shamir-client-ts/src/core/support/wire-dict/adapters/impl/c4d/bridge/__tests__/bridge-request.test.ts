/**
 * Bridge REQUEST oracles (task #2210, lane A2).
 *
 * Each case feeds a value the PUBLIC BUILDERS produce into the one internal
 * lowering (`lowerDbRequest`) and compares the result with an independently
 * written ADAPTER named form — the shape the wire dictionary's own adapters
 * document — and, where the frame matters, with the bytes the production
 * root encoder writes from that form. A failing case prints both trees, so
 * the first differing member is named, not merely "not equal".
 */

import { describe, expect, it } from 'vitest';
import { Batch } from '../../../../../../../builders/write/batch.js';
import { Query, atVersion } from '../../../../../../../builders/read/query.js';
import { filter } from '../../../../../../../builders/read/filter.js';
import { select } from '../../../../../../../builders/read/select.js';
import { insert, update, upsert, del } from '../../../../../../../builders/write/write.js';
import { call } from '../../../../../../../builders/write/call.js';
import { listTables } from '../../../../../../../builders/ddl/index.js';
import { subscribe } from '../../../../../../../builders/stream/subscribe.js';
import { applicationSchemaStatus } from '../../../../../../../builders/admin/schema-migration/wire.js';
import { encodeDbRequest } from '../../../../../root/request.js';
import { sliceCodec } from '../../../../slice-codec.js';
import { WireWriter } from '../../../../../primitives/writer.js';
import { OperandExt } from '../../../c4j/query-value.js';
import { BATCH_OP_VARIANTS } from '../../../../c4m/batch-op.js';
import { BATCH_OP_DISCRIMINATOR_KEYS, lowerDbRequest } from '../db-bridge.js';

const hexOfBytes = (bytes: Uint8Array): string =>
  [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');

/** Wrap one built batch into the Execute root the clients send. */
function executeRoot(batch: object): Record<string, unknown> {
  return { op: 'execute', query_version: 4, db: 'app', batch };
}

/** The requests map of a lowered Execute root. */
function loweredQueries(lowered: Record<string, unknown>): Record<string, unknown> {
  const batch = lowered['batch'] as { queries?: Record<string, unknown> } | undefined;
  if (batch?.queries === undefined) throw new Error(`lowered request carries no batch.queries: ${JSON.stringify(lowered)}`);
  return batch.queries;
}

describe('numeric dial bridge: request lowering', () => {
  it('recursive_control_lowers_by_declared_type', () => {
    // forEach: the builder's `for_each` is the adapter's `batch` member, its
    // `over` a FilterValue; sub-batch `bind` values are FilterValues; an
    // entry `when` guard is a Filter.
    const batch = {
      id: 1,
      queries: {
        n: {
          // `ForEachOp` is the FLAT builder shape (`BatchOpInput` includes
          // `ForEachOp` itself): `for_each` is its own member AND the
          // discriminator, never a wrapping key.
          over: filter.queryRef('@g'),
          bind_row: 'row',
          for_each: { id: 2, queries: { inner: { from: 'users' } } },
        },
        s: { batch: { id: 3, queries: { x: { from: 'users' } } }, bind: { p: filter.param('row') } },
        g: { from: 'users', when: filter.eq('a', 1) },
      },
    };
    const lowered = lowerDbRequest(executeRoot(batch)) as Record<string, unknown>;
    expect(loweredQueries(lowered)).toEqual({
      // Zero-based op slots per body, declaration order (n=0, s=1, g=2);
      // the child bodies number their own single op from 0.
      0: {
        op: {
          variant: 'for_each',
          over: { variant: 'QueryRef', op: 2, steps: [] },
          bind_row: 0,
          batch: { id: 2, queries: { 0: { op: { variant: 'from', from: { repo: 'main', table: 'users' } } } } },
        },
      },
      1: {
        op: {
          variant: 'batch',
          batch: { id: 3, queries: { 0: { op: { variant: 'from', from: { repo: 'main', table: 'users' } } } } },
          bind: { 0: { variant: 'Param', slot: 0 } },
        },
      },
      2: {
        op: { variant: 'from', from: { repo: 'main', table: 'users' } },
        when: { variant: 'eq', field: ['a'], value: { variant: 'Int', value: 1 } },
      },
    });
  });

  it('write_ops_lower_their_table_ref_filter_and_data_slots', () => {
    const queries = loweredQueries(lowerDbRequest(executeRoot({
      id: 1,
      queries: {
        i: insert('users', [{ a: 1 }]),
        u: update('users').set({ a: 2 }).where(filter.eq('a', 1)).build(),
        s: upsert('users', 1, { a: 3 }),
        d: del('users', filter.ne('a', 9)),
      },
    })) as Record<string, unknown>);
    expect(queries).toEqual({
      0: {
        op: {
          variant: 'insert_into',
          insert_into: { repo: 'main', table: 'users' },
          values: [{ entries: [{ key: 'a', value: 1 }] }],
        },
      },
      1: {
        op: {
          variant: 'update',
          update: { repo: 'main', table: 'users' },
          set: { entries: [{ key: 'a', value: 2 }] },
          where: { variant: 'eq', field: ['a'], value: { variant: 'Int', value: 1 } },
        },
      },
      2: {
        op: {
          variant: 'set',
          set: { repo: 'main', table: 'users' },
          key: 1,
          value: { entries: [{ key: 'a', value: 3 }] },
        },
      },
      3: {
        op: {
          variant: 'delete_from',
          delete_from: { repo: 'main', table: 'users' },
          where: { variant: 'ne', field: ['a'], value: { variant: 'Int', value: 9 } },
        },
      },
    });
  });

  it('reads_lower_select_group_order_pagination_and_temporal', () => {
    const query = Query.withRepo('hot', 'sessions')
      .select([
        select.all(),
        select.field('a', 'x'),
        select.countAll('n'),
        select.aggregate('sum', 'a'),
        select.aggregateFn('percentile', 'a'),
        select.func('strings/upper', ['a']),
        select.expr(selectExprAdd()),
      ])
      .distinct()
      .where(filter.and([filter.gte('a', 1), filter.fts('body', 'x')]))
      .groupBy('a')
      .having(filter.gt('a', 2))
      .orderByDesc('a')
      .limit(5)
      .asOf(atVersion(7))
      .build();
    const lowered = loweredQueries(lowerDbRequest(executeRoot({ id: 1, queries: { r: query } }))) as Record<string, unknown>;
    const op = (lowered['0'] as { op: Record<string, unknown> }).op;
    expect(op['variant']).toBe('from');
    expect(op['from']).toEqual({ repo: 'hot', table: 'sessions' });
    expect(op['pagination']).toEqual({ variant: 'LimitOffset', limit: 5, offset: 0 });
    expect(op['temporal']).toEqual({ variant: 'as_of', at: { variant: 'version', 0: 7 } });
    const selectForm = op['select'] as {
      distinct?: unknown;
      // A unit variant is the bare wire string; a struct variant the object.
      items?: readonly (string | Record<string, unknown>)[];
    };
    expect(selectForm.distinct).toBe(true);
    // A UNIT variant's adapter named form is the bare wire string
    // (`root/nested.ts`: `All` = `01`); a struct variant is the
    // `{variant, …}` object. Both are read here, so the unit/struct split is
    // pinned rather than papered over.
    expect(selectForm.items?.map((item) => (typeof item === 'string' ? item : item['variant']))).toEqual([
      'all', 'field', 'count_all', 'aggregate', 'aggregate_fn', 'function', 'expr',
    ]);
    // `AggregateField` is untagged: a path is the `Field` newtype, `null` the
    // `All` unit wire string.
    const itemAt = (index: number): Record<string, unknown> =>
      (selectForm.items?.[index] ?? {}) as Record<string, unknown>;
    expect(itemAt(3)['field']).toEqual({ variant: 'Field', 0: ['a'] });
    expect(itemAt(2)['alias']).toBe('n');
    const where = op['where'] as { variant?: unknown; filters?: readonly Record<string, unknown>[] };
    expect(where.variant).toBe('and');
    expect(where.filters?.[1]?.['variant']).toBe('fts');
    const group = op['group_by'] as { fields?: unknown; having?: Record<string, unknown> };
    expect(group.fields).toEqual([['a']]);
    expect(group.having?.['variant']).toBe('gt');
    const order = op['order_by'] as { items?: readonly Record<string, unknown>[] };
    expect(order.items?.[0]).toEqual({ field: ['a'], direction: 'desc' });
  });

  it('the_four_deliver_modes_lower_to_the_adapter_forms', () => {
    const callOp = call('maintenance');
    const lowered = loweredQueries(lowerDbRequest(executeRoot({
      id: 1,
      queries: {
        defaults: subscribe([{ store: 'main', table: 'users' }]),
        records: subscribe([{ store: 'main', table: 'users', deliver: 'records' }]),
        keys: subscribe([{ store: 'main', table: 'users', deliver: 'keys' }]),
        called: subscribe([{ store: 'main', table: 'users', call: callOp }]),
        batched: subscribe([{
          store: 'main',
          table: 'users',
          handle: () => Batch.create().add('inner', { from: 'users' }),
        }]),
      },
    })) as Record<string, unknown>);
    // Zero-based op slots per body, declaration order
    // (defaults=0, records=1, keys=2, called=3, batched=4).
    const deliverOf = (slot: string): unknown =>
      ((lowered[slot] as { op: { deliver?: unknown } }).op).deliver;
    // No explicit mode: the member stays ABSENT (the adapter's own default).
    expect('deliver' in (lowered['0'] as { op: Record<string, unknown> }).op).toBe(false);
    expect(deliverOf('1')).toBe('records');
    expect(deliverOf('2')).toBe('keys');
    expect(deliverOf('3')).toEqual({ variant: 'call', 0: callOp });
    const batched = deliverOf('4') as { variant?: string; 0?: { batch?: { queries?: Record<string, unknown> } } };
    expect(batched.variant).toBe('batch');
    expect(batched['0']?.batch?.queries?.['0']).toEqual({
      op: { variant: 'from', from: { repo: 'main', table: 'users' } },
    });
  });

  it('an_enum_payload_batch_op_encodes_with_its_own_variant_nested', () => {
    // ListOp is an ENUM payload: it stays under its discriminator key, so
    // the BatchOp `variant` is not overwritten. Bytes come from the
    // production root encoder fed the adapter form directly.
    const lowered = lowerDbRequest(executeRoot({ id: 1, queries: { l: listTables({ repo: 'hot' }) } }));
    const expected = executeRoot({
      id: 1,
      queries: { 0: { op: { variant: 'list', list: { variant: 'tables', repo: 'hot' } } } },
    });
    expect(hexOfBytes(encodeDbRequest(lowered as never))).toBe(hexOfBytes(encodeDbRequest(expected as never)));
  });

  it('an_executable_write_operand_rides_the_numeric_extension', () => {
    const operandWriter = new WireWriter();
    sliceCodec().write(operandWriter, 'FilterValue', { variant: 'FnCall', call: 'NOW' }, 64);
    const lowered = lowerDbRequest(executeRoot({
      id: 1,
      queries: { i: insert('users', [{ created_at: filter.fn('NOW'), total: 3 }]) },
    }));
    const expected = executeRoot({
      id: 1,
      queries: {
        0: {
          op: {
            variant: 'insert_into',
            insert_into: { repo: 'main', table: 'users' },
            values: [{
              entries: [
                { key: 'created_at', value: new OperandExt(operandWriter.finish()) },
                { key: 'total', value: 3 },
              ],
            }],
          },
        },
      },
    });
    expect(hexOfBytes(encodeDbRequest(lowered as never))).toBe(hexOfBytes(encodeDbRequest(expected as never)));
  });

  it('a_field_ref_alone_stays_data_never_an_operand', () => {
    // Rust `executable_map`: a `$ref`-only map is NOT executable — it stays a
    // plain map with a `$ref` key (the planner classifies it later).
    const lowered = loweredQueries(lowerDbRequest(executeRoot({
      id: 1,
      queries: { i: insert('users', [{ total: filter.ref('price') }]) },
    })) as Record<string, unknown>);
    const values = ((lowered['0'] as { op: { values: readonly Record<string, unknown>[] } }).op).values;
    expect(values[0]).toEqual({ entries: [{ key: 'total', value: { entries: [{ key: '$ref', value: ['price'] }] } }] });
  });

  it('application_schema_status_lowers_to_the_nested_external_enum_shape', () => {
    const request = executeRoot({
      id: 1,
      queries: { s: applicationSchemaStatus({ database_identity: '1111111111111111' }) },
    });
    expect(loweredQueries(lowerDbRequest(request) as Record<string, unknown>)['s']).toMatchObject({
      op: {
        variant: 'application_schema',
        application_schema: {
          variant: 'application_schema_status',
          protocol_version: 1,
          target: { database_identity: '1111111111111111' },
        },
      },
    });
  });

  it('lowering_is_idempotent_and_never_mutates_the_caller', () => {
    const request = executeRoot({ id: 1, queries: { r: Query.from('users').where(filter.eq('a', 1)).build() } });
    const snapshot = structuredClone(request);
    const once = lowerDbRequest(request);
    const twice = lowerDbRequest(once);
    expect(twice).toEqual(once);
    expect(request).toEqual(snapshot); // actual (after) vs expected (before) on failure
  });

  it('the_discriminator_table_covers_all_93_batch_op_arms', () => {
    // The bridge derives its discriminator keys from the adapter's closed
    // variant table, which the public-path test pins against the Rust
    // `op_kind!` macro; here the COUNT and uniqueness are pinned, so a
    // silently dropped arm cannot pass.
    expect(BATCH_OP_DISCRIMINATOR_KEYS.size).toBe(93);
    expect(BATCH_OP_DISCRIMINATOR_KEYS.size).toBe(BATCH_OP_VARIANTS.length);
  });
});

/** `select.expr` needs a `SelectExpr` tree; keep the literal small. */
function selectExprAdd(): Parameters<typeof select.expr>[0] {
  return { op: 'add', left: { op: 'field', path: ['a'] }, right: { op: 'literal', value: 1 } };
}
