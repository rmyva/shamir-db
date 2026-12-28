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
import { StrictReader } from '../../../../../primitives/reader.js';
import { BATCH_OP_VARIANTS } from '../../../../c4m/batch-op.js';
import { OperandExt } from '../../../c4j/query-value.js';
import { BATCH_OP_DISCRIMINATOR_KEYS, lowerDbRequest } from '../db-bridge.js';
import { DictionaryCache, RepoDictionaryScope } from '../../../../../../dictionary/dictionary-cache.js';

import type { BridgeDictionary } from '../lower-schema.js';

const hexOfBytes = (bytes: Uint8Array): string =>
  [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');

/** Golden bytes: READ-ONLY shared Rust encoder vectors
 * `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/
 * numeric_vectors.json` — never a hand count.
 * - `insertop-records-idmsgpack` = `8200a575736572730291c40581c4010107`
 *   (its member-2 row BIN carries `81c4010107` = `{bin1(1): 7}`);
 * - `insertop-returning-address` row BIN (member 2's element)
 *   = `81c4011181c4022c01a15a` = `{bin1(17): {bin2(300): "Z"}}`. */
const GOLDEN_IDMSGPACK_ROW_HEX = '81c4010107';
const GOLDEN_ADDRESS_ROW_HEX = '81c4011181c4022c01a15a';

/** A delivered dictionary with `n=1, total=9, address=17, city=300`. */
function deliveredScope(touch?: (names: readonly string[]) => ReadonlyMap<string, bigint>): RepoDictionaryScope {
  const cache = new DictionaryCache();
  cache.applySnapshots([
    {
      database: 'app',
      repo: 'main',
      incarnation: new Uint8Array([
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
        0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
      ]),
      watermark: 9n,
      complete: true,
      entries: [
        [1n, 'n'],
        [9n, 'total'],
        [17n, 'address'],
        [300n, 'city'],
      ],
    },
  ]);
  return new RepoDictionaryScope(cache, 'app', 'main', touch);
}

/** The `records_idmsgpack` rows of the lowered INSERT op (op slot 0). */
function loweredInsertRows(batch: object, scope?: RepoDictionaryScope): Uint8Array[] {
  const lowered = lowerDbRequest(
    executeRoot(batch),
    scope === undefined ? {} : { dictionary: scope as unknown as BridgeDictionary },
  ) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
  const op = lowered.batch.queries['0']?.op as Record<string, unknown>;
  expect(op['variant']).toBe('insert_into');
  // Member `values` is replaced by `records_idmsgpack` (member id 2).
  expect(op['values']).toBeUndefined();
  return op['records_idmsgpack'] as Uint8Array[];
}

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

/** Decode one write-operand `OperandExt` payload as a named `FilterValue`. */
function decodeOperand(operand: unknown): unknown {
  expect(operand).toBeInstanceOf(OperandExt);
  const reader = new StrictReader((operand as OperandExt).data);
  const decoded = sliceCodec().read(reader, 'FilterValue', 64);
  reader.finish();
  return decoded;
}

describe('numeric dial bridge: request lowering', () => {
  it('recursive_control_lowers_by_declared_type', () => {
    // forEach: the builder's `for_each` is the adapter's `batch` member, its
    // `over` a FilterValue evaluated in the PARENT scope; the loop element
    // binding `row` is allocated as BindingSlot 0 of the for-each's own
    // child scope. SubBatchOp: the bind VALUES evaluate in the enclosing
    // (here: the for-each child) scope and the nested body numbers its own
    // `$param` slots from 0 in bind declaration order (field-id-wire.md §7).
    const batch = {
      id: 1,
      queries: {
        n: {
          // `ForEachOp` is the FLAT builder shape (`BatchOpInput` includes
          // `ForEachOp` itself): `for_each` is its own member AND the
          // discriminator, never a wrapping key.
          over: filter.queryRef('@g'),
          bind_row: 'row',
          for_each: {
            id: 2,
            queries: {
              s: {
                batch: {
                  id: 3,
                  queries: { x: { from: 'users', when: filter.eq('a', filter.param('p')) } },
                },
                bind: { p: filter.param('row') },
              },
            },
          },
        },
        g: { from: 'users', when: filter.eq('a', 1) },
      },
    };
    const lowered = lowerDbRequest(executeRoot(batch)) as Record<string, unknown>;
    expect(loweredQueries(lowered)).toEqual({
      // Zero-based op slots per body, declaration order (n=0, g=1); the
      // for-each's nested body numbers its own single op from 0.
      0: {
        op: {
          variant: 'for_each',
          over: { variant: 'QueryRef', op: 1, steps: [] },
          bind_row: 0,
          batch: {
            id: 2,
            queries: {
              0: {
                op: {
                  variant: 'batch',
                  // `bind` values lower in the PARENT (for-each child) scope:
                  // `row` is BindingSlot 0 there.
                  bind: { 0: { variant: 'Param', slot: 0 } },
                  // The nested body resolves `$param: "p"` through ITS OWN
                  // scope: `p` is BindingSlot 0 of the sub-batch.
                  batch: {
                    id: 3,
                    queries: {
                      0: {
                        op: { variant: 'from', from: { repo: 'main', table: 'users' } },
                        when: {
                          variant: 'eq',
                          field: ['a'],
                          value: { variant: 'Param', slot: 0 },
                        },
                      },
                    },
                  },
                },
              },
            },
          },
        },
      },
      1: {
        op: { variant: 'from', from: { repo: 'main', table: 'users' } },
        when: { variant: 'eq', field: ['a'], value: { variant: 'Int', value: 1 } },
      },
    });
  });

  it('a_decimal_op_alias_mixed_with_named_aliases_is_refused', () => {
    // An alias that is itself a decimal number is refused at lowering
    // (typed, naming the alias): it could collide with a real op slot.
    const request = executeRoot({
      id: 1,
      queries: { '1': { from: 'users' }, g: { from: 'users' } },
    });
    expect(() => lowerDbRequest(request)).toThrow(/"1".*decimal/);
  });

  it('a_decimal_bind_alias_is_refused', () => {
    // A bind alias that is itself a decimal number cannot name a
    // BindingSlot: refused with a typed error naming the alias.
    const request = executeRoot({
      id: 1,
      queries: {
        s: { batch: { id: 3, queries: { x: { from: 'users' } } }, bind: { '0': 1 } },
      },
    });
    expect(() => lowerDbRequest(request)).toThrow(/"0"/);
  });

  it('write_ops_lower_their_table_ref_filter_and_data_slots', () => {
    // INSERT is NOT part of this named-form case anymore: its `values` rows
    // lower to id-keyed msgpack through the delivered dictionary (see the
    // INSERT cases below); update/set/delete keep their named data slots.
    const queries = loweredQueries(lowerDbRequest(executeRoot({
      id: 1,
      queries: {
        u: update('users').set({ a: 2 }).where(filter.eq('a', 1)).build(),
        s: upsert('users', 1, { a: 3 }),
        d: del('users', filter.ne('a', 9)),
      },
    })) as Record<string, unknown>);
    expect(queries).toEqual({
      0: {
        op: {
          variant: 'update',
          update: { repo: 'main', table: 'users' },
          set: { entries: [{ key: 'a', value: 2 }] },
          where: { variant: 'eq', field: ['a'], value: { variant: 'Int', value: 1 } },
        },
      },
      1: {
        op: {
          variant: 'set',
          set: { repo: 'main', table: 'users' },
          key: 1,
          value: { entries: [{ key: 'a', value: 3 }] },
        },
      },
      2: {
        op: {
          variant: 'delete_from',
          delete_from: { repo: 'main', table: 'users' },
          where: { variant: 'ne', field: ['a'], value: { variant: 'Int', value: 9 } },
        },
      },
    });
  });

  it('an_insert_row_lowers_to_id_keyed_msgpack_matching_the_golden_vector', () => {
    // `insertop-records-idmsgpack` golden: one row `{bin1(1): 7}` — the
    // spelling `n` lowers to FieldId 1 through the delivered dictionary and
    // the `[repo, Inc]` scope table attaches automatically.
    const rows = loweredInsertRows(
      { id: 1, queries: { i: insert('users', [{ n: 7 }]) } },
      deliveredScope(),
    );
    expect(rows).toHaveLength(1);
    expect(hexOfBytes(rows[0] as Uint8Array)).toBe(GOLDEN_IDMSGPACK_ROW_HEX);
  });

  it('a_nested_data_row_lowers_to_the_address_golden_vector', () => {
    // `insertop-returning-address` golden row: nested map keys lower to the
    // canonical `K(F)` bins (17 = 1-byte LE, 300 = 2-byte LE).
    const rows = loweredInsertRows(
      { id: 1, queries: { i: { insert_into: 't', values: [{ address: { city: 'Z' } }] } } },
      deliveredScope(),
    );
    expect(rows).toHaveLength(1);
    expect(hexOfBytes(rows[0] as Uint8Array)).toBe(GOLDEN_ADDRESS_ROW_HEX);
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
    // Inside an id-keyed row, the executable operand rides the ext-type-1
    // extension over the numeric FilterValue frame; the literal stays a
    // plain value under its K(F) key.
    const operandWriter = new WireWriter();
    sliceCodec().write(operandWriter, 'FilterValue', { variant: 'FnCall', call: 'NOW' }, 64);
    const frame = operandWriter.finish();
    // `total` (id 9) a literal first, then `n` (id 1) carrying the operand
    // LAST (rows keep insertion order) — both fully delivered, so no touch is
    // involved.
    const operandRows = loweredInsertRows({
      id: 1,
      queries: { i: insert('users', [{ total: 3, n: filter.fn('NOW') }]) },
    }, deliveredScope());
    const row = operandRows[0] as Uint8Array;
    // map2 { bin[9]: 3,
    //        bin[1]: ext type 1 over the numeric FilterValue frame } — the
    // ext payload is the frame, in the writer's canonical shortest header;
    // the K(F) keys and layout are structural, never hand-counted hex.
    expect(row[0]).toBe(0x82);
    expect(row.subarray(1, 5)).toEqual(new Uint8Array([0xc4, 0x01, 0x09, 0x03]));
    expect(row.subarray(5, 8)).toEqual(new Uint8Array([0xc4, 0x01, 0x01]));
    expect(row.length).toBeGreaterThan(frame.length + 5);
    expect(row.subarray(row.length - frame.length)).toEqual(frame);
    expect(row[row.length - frame.length - 1]).toBe(1); // ext type 1
    // The canonical shortest ext header: fixext (d4..d8, one byte before the
    // type) for payloads of 1/2/4/8/16 bytes, ext8 (c7, length byte, type)
    // for the other lengths up to 255.
    if ([1, 2, 4, 8, 16].includes(frame.length)) {
      expect([0xd4, 0xd5, 0xd6, 0xd7, 0xd8]).toContain(row[row.length - frame.length - 2]);
    } else {
      expect(row[row.length - frame.length - 3]).toBe(0xc7);
      expect(row[row.length - frame.length - 2]).toBe(frame.length);
    }
  });

  it('a_field_ref_alone_stays_data_never_an_operand', () => {
    // Rust `executable_map`: a `$ref`-only map is NOT executable — it stays
    // a plain data map inside the id-keyed row (its key and the outer key
    // lower through the dictionary; there is NO ext-type-1 marker).
    const cache = new DictionaryCache();
    cache.applySnapshots([{
      database: 'app',
      repo: 'main',
      incarnation: new Uint8Array(16).fill(2),
      watermark: 2n,
      complete: true,
      entries: [[1n, '$ref'], [17n, 'total']],
    }]);
    const scope = new RepoDictionaryScope(cache, 'app', 'main');
    const rows = loweredInsertRows({
      id: 1,
      queries: { i: insert('users', [{ total: filter.ref('price') }]) },
    }, scope);
    const row = rows[0] as Uint8Array;
    // map1 { bin[17]: map1 { bin[1]: ["price"] } } — structural, never
    // hand-counted hex; the ref array is a plain msgpack array (0x91).
    expect(row[0]).toBe(0x81);
    expect(row.subarray(1, 4)).toEqual(new Uint8Array([0xc4, 0x01, 17]));
    expect(row[4]).toBe(0x81);
    expect(row.subarray(5, 8)).toEqual(new Uint8Array([0xc4, 0x01, 0x01]));
    expect(row[8]).toBe(0x91);
    expect(new TextDecoder().decode(row.subarray(10))).toBe('price');
    expect(row[9]).toBe(0xa5);
    // A `$ref`-only map never rides the operand extension.
    expect([...row]).not.toContain(0xd4);
    expect([...row]).not.toContain(0xd5);
  });

  it('application_schema_status_lowers_to_the_nested_external_enum_shape', () => {
    const request = executeRoot({
      id: 1,
      queries: { s: applicationSchemaStatus({ database_identity: '1111111111111111' }) },
    });
    expect(loweredQueries(lowerDbRequest(request) as Record<string, unknown>)['0']).toMatchObject({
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

  it('the_discriminator_table_covers_all_91_batch_op_arms', () => {
    // The bridge derives its discriminator keys from the adapter's closed
    // variant table, which the public-path test pins against the Rust
    // `op_kind!` macro; here the COUNT and uniqueness are pinned, so a
    // silently dropped arm cannot pass. The table holds 91 live arms; the
    // numeric id space 0..94 additionally reserves the four ids 22-25
    // (`RESERVED_START`/`RESERVED_COUNT` in `adapters/c4m/batch-op.ts`),
    // which the stale count of 95 double-counted as arms.
    expect(BATCH_OP_DISCRIMINATOR_KEYS.size).toBe(91);
    expect(BATCH_OP_DISCRIMINATOR_KEYS.size).toBe(BATCH_OP_VARIANTS.length);
  });

  it('an_update_operand_keeps_the_enclosing_batch_alias_ctx', () => {
    // `$query` resolves through the enclosing batch alias map; an empty
    // ctx throws "unknown alias".
    const lowered = lowerDbRequest(executeRoot({
      id: 1,
      queries: {
        src: { from: 'users' },
        u: update('users').set({ ref: filter.fn('NOW', [filter.queryRef('src')]) }).build(),
      },
    })) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
    const op = lowered.batch.queries['1']?.op as {
      set: { entries: { key: string; value: unknown }[] };
    };
    const operand = op.set.entries[0]?.value;
    expect(decodeOperand(operand)).toEqual({
      variant: 'FnCall',
      call: { variant: 'Complex', name: 'NOW', args: [{ variant: 'QueryRef', op: 0n, steps: [] }] },
    });
  });

  it('a_for_each_update_operand_keeps_the_enclosing_binding_ctx', () => {
    // `$param` resolves through the enclosing for-each binding map; an
    // empty ctx throws "unbound binding".
    const lowered = lowerDbRequest(executeRoot({
      id: 1,
      queries: {
        f: {
          over: [1],
          bind_row: 'row',
          for_each: {
            id: 2,
            queries: {
              u: update('users').set({ copied: filter.fn('NOW', [filter.param('row')]) }).build(),
            },
          },
        },
      },
    })) as {
      batch: {
        queries: Record<string, {
          op: { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
        }>;
      };
    };
    const nestedOp = lowered.batch.queries['0']?.op.batch.queries['0']?.op as {
      set: { entries: { key: string; value: unknown }[] };
    };
    const operand = nestedOp.set.entries[0]?.value;
    expect(decodeOperand(operand)).toEqual({
      variant: 'FnCall',
      call: { variant: 'Complex', name: 'NOW', args: [{ variant: 'Param', slot: 0n }] },
    });
  });
});

/** `select.expr` needs a `SelectExpr` tree; keep the literal small. */
function selectExprAdd(): Parameters<typeof select.expr>[0] {
  return { op: 'add', left: { op: 'field', path: ['a'] }, right: { op: 'literal', value: 1 } };
}

describe('subscribe members the builder sets', () => {
  const root = (op: object) => ({
    op: 'execute', query_version: 5, db: 'db', batch: { id: 1, queries: { s: op } },
  });

  it('keeps incarnations', () => {
    const request = root(subscribe({ table: 't' }, { incarnations: true }));
    const lowered = lowerDbRequest(request) as unknown as {
      batch: { queries: Record<string, { op: Record<string, unknown> }> };
    };
    expect(lowered.batch.queries['0']!.op['incarnations']).toBe(true);
    expect(() => encodeDbRequest(lowered as never)).not.toThrow();
  });

  it('refuses a member beside the delivery object', () => {
    const request = root({ subscribe: [{ table: 't', events: 'all' }], deliver: { call: { call: 'f' }, extra: 1 } });
    expect(() => lowerDbRequest(request)).toThrow(/extra/);
  });
});
