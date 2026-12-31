/**
 * INSERT lowering through the delivered dictionary (FK1-D §8, task #2333):
 * the builder's `values` rows lower to id-keyed msgpack
 * `records_idmsgpack` (member id 2, `Vec<ByteBuf>`), every map key becomes
 * the canonical `K(F)` field-key BIN, the `[repo, Inc]` scope table attaches
 * automatically, and a lowering miss touches via op 61 ONCE and then fails
 * closed naming the spelling.
 *
 * Golden bytes are the shared Rust encoder vectors — READ-ONLY source
 * `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/
 * numeric_vectors.json` — never a hand count:
 * - `insertop-records-idmsgpack`  = `8200a575736572730291c40581c4010107`
 * - `insertop-returning-address`  (the row BIN inside member 2)
 *   = `c40b81c4011181c4022c01a15a`
 */

import { describe, expect, it } from 'vitest';

import { sliceCodec } from '../../../../slice-codec.js';
import { WireWriter } from '../../../../../primitives/writer.js';
import { filter } from '../../../../../../../builders/read/filter.js';
import { insert } from '../../../../../../../builders/write/write.js';
import { StrictReader } from '../../../../../primitives/reader.js';
import { readWriteDVal } from '../../../c4e/dval.js';
import { lowerDbRequest } from '../db-bridge.js';
import { DictionaryCache, DictionaryFieldError, RepoDictionaryScope } from '../../../../../../dictionary/dictionary-cache.js';

import type { BridgeDictionary } from '../lower-schema.js';

const hexOfBytes = (bytes: Uint8Array): string =>
  [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');

/** `insertop-records-idmsgpack` golden vector: BatchOp id 1 (insert),
 * target `users`, member 2 = one row BIN `{bin1(0x01): 7}`. */
const GOLDEN_INSERT_OP_HEX = '8200a575736572730291c40581c4010107';
/** `insertop-returning-address` golden row BIN (member 2's element):
 * `{bin1(0x11=17): {bin2(0x012c=300): "Z"}}`. */
const GOLDEN_ADDRESS_ROW_HEX = '81c4011181c4022c01a15a';

/** A delivered dictionary with `address=17, city=300, active=9, n=1`. */
function deliveredScope(touch?: (names: readonly string[]) => ReadonlyMap<string, bigint>): RepoDictionaryScope {
  const cache = new DictionaryCache();
  cache.applySnapshots([
    {
      database: 'db',
      repo: 'main',
      incarnation: new Uint8Array([
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
        0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
      ]),
      watermark: 9n,
      complete: true,
      entries: [
        [1n, 'n'],
        [9n, 'active'],
        [17n, 'address'],
        [300n, 'city'],
      ],
    },
  ]);
  return new RepoDictionaryScope(cache, 'db', 'main', touch);
}

function executeRoot(batch: object): Record<string, unknown> {
  return { op: 'execute', query_version: 5, db: 'app', batch };
}

/** Encode one lowered BatchOp payload with the wire dictionary adapters. */
function encodeInsertOp(lowered: Record<string, unknown>): Uint8Array {
  // The lowered BatchOp entry carries its `variant` discriminator; the
  // InsertOp slice type is the payload without it.
  const { variant: _variant, ...payload } = lowered;
  const writer = new WireWriter();
  sliceCodec().write(writer, 'InsertOp', payload, 64);
  return writer.finish();
}

describe('bridge: INSERT lowering through the dictionary', () => {
  it('a_row_lowers_to_id_keyed_msgpack_matching_the_golden_vector', () => {
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: { i: { insert_into: 'users', values: [{ n: 7 }] } },
      }),
      { dictionary: deliveredScope() as unknown as BridgeDictionary },
    ) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
    const op = lowered.batch.queries['0']?.op as Record<string, unknown>;
    expect(op['variant']).toBe('insert_into');
    // Member `values` is replaced by `records_idmsgpack` (member id 2).
    expect(op['values']).toBeUndefined();
    const rows = op['records_idmsgpack'] as Uint8Array[];
    expect(rows).toHaveLength(1);
    // Row BIN of the Rust vector `insertop-records-idmsgpack`: {bin1(1): 7}.
    expect(hexOfBytes(rows[0] as Uint8Array)).toBe('81c4010107');
    // The whole lowered op re-encodes to the Rust vector's exact bytes.
    expect(hexOfBytes(encodeInsertOp(op))).toBe(GOLDEN_INSERT_OP_HEX);
  });

  it('nested_map_keys_lower_to_the_canonical_field_key_bins', () => {
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: { i: { insert_into: 't', values: [{ address: { city: 'Z' } }] } },
      }),
      { dictionary: deliveredScope() as unknown as BridgeDictionary },
    ) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
    const op = lowered.batch.queries['0']?.op as Record<string, unknown>;
    const rows = op['records_idmsgpack'] as Uint8Array[];
    // `insertop-returning-address` golden: bin8-framed row, map key 17 as a
    // 1-byte LE bin, nested key 300 as a 2-byte LE bin, literal "Z".
    expect(hexOfBytes(rows[0] as Uint8Array)).toBe(GOLDEN_ADDRESS_ROW_HEX);
  });

  it('the_scope_table_attaches_automatically_never_a_placeholder', () => {
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: { i: { insert_into: 'users', values: [{ n: 7 }] } },
      }),
      { dictionary: deliveredScope() as unknown as BridgeDictionary },
    ) as { batch: { scopes?: unknown } };
    expect(lowered.batch.scopes).toEqual([
      [
        'main',
        new Uint8Array([
          0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
          0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
        ]),
      ],
    ]);
  });

  it('an_explicit_scope_table_stays_the_override', () => {
    const inc = new Uint8Array(16).fill(3);
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        scopes: [['main', inc]],
        queries: { i: { insert_into: 'users', values: [{ n: 7 }] } },
      }),
      { dictionary: deliveredScope() as unknown as BridgeDictionary },
    ) as { batch: { scopes?: unknown } };
    expect(lowered.batch.scopes).toEqual([['main', inc]]);
  });

  it('a_miss_touches_once_through_op_61_and_the_retry_succeeds', () => {
    const touched: string[][] = [];
    const scope = deliveredScope((names) => {
      touched.push([...names]);
      const reply = new Map<string, bigint>();
      for (const name of names) reply.set(name, 400n);
      return reply;
    });
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: { i: { insert_into: 'users', values: [{ n: 7, email: 'x' }] } },
      }),
      { dictionary: scope as unknown as BridgeDictionary },
    ) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
    // Exactly ONE touch, with the missing spelling; the retry resolved it.
    expect(touched).toEqual([['email']]);
    const rows = (lowered.batch.queries['0']?.op as Record<string, unknown>)['records_idmsgpack'] as Uint8Array[];
    // map2 { bin[0x01]: 7, bin[0x9001 (400 LE)]: "x" }.
    expect(hexOfBytes(rows[0] as Uint8Array)).toBe('82c4010107c4029001a178');
  });

  it('a_second_miss_fails_closed_naming_the_spelling', () => {
    const touched: string[][] = [];
    const scope = deliveredScope((names) => {
      touched.push([...names]);
      return new Map();
    });
    let raised: unknown;
    try {
      lowerDbRequest(
        executeRoot({
          id: 1,
          queries: { i: { insert_into: 'users', values: [{ email: 'x' }] } },
        }),
        { dictionary: scope as unknown as BridgeDictionary },
      );
    } catch (caught) {
      raised = caught;
    }
    // Exactly ONE touch; the retry missed again and failed closed.
    expect(touched).toEqual([['email']]);
    expect(raised).toBeInstanceOf(DictionaryFieldError);
    expect((raised as DictionaryFieldError).field).toBe('email');
  });

  it('a_nested_body_inherits_the_scope_table_and_emits_none', () => {
    // §A member 13 / §B.6: the `[repo, Inc]` table attaches at the
    // OUTERMOST batch only; the SubBatchOp's nested body emits NO `scopes`
    // and its ops still lower through the inherited single scope.
    const inc = new Uint8Array([
      0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
      0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    ]);
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: {
          s: {
            batch: { id: 2, queries: { inner: { insert_into: 'users', values: [{ n: 7 }] } } },
          },
        },
      }),
      { dictionary: deliveredScope() as unknown as BridgeDictionary },
    ) as { batch: { scopes?: unknown; queries: Record<string, { op: Record<string, unknown> }> } };
    expect(lowered.batch.scopes).toEqual([['main', inc]]);
    const sub = lowered.batch.queries['0']?.op as Record<string, unknown>;
    expect(sub['variant']).toBe('batch');
    const nested = sub['batch'] as { scopes?: unknown; queries: Record<string, { op: Record<string, unknown> }> };
    expect(nested.scopes).toBeUndefined();
    // The nested insert still lowers through the inherited scope.
    const rows = nested.queries['0']?.op['records_idmsgpack'] as Uint8Array[];
    expect(hexOfBytes(rows[0] as Uint8Array)).toBe('81c4010107');
  });

  it('values_without_a_dictionary_scope_refuse_never_a_placeholder', () => {
    expect(() =>
      lowerDbRequest(
        executeRoot({
          id: 1,
          queries: { i: { insert_into: 'users', values: [{ n: 7 }] } },
        }),
      ),
    ).toThrow(/dictionary scope/);
  });

  it('a_refused_record_says_why_before_the_missing_dictionary_scope', () => {
    const lowered = (values: unknown[]) => () =>
      lowerDbRequest(executeRoot({ id: 1, queries: { i: { insert_into: 'users', values } } }));
    expect(lowered([{ n: 7 }, undefined])).toThrow(/a required member cannot be undefined/);
    expect(lowered([new Date(0)])).toThrow(/plain objects only/);
    expect(lowered([{ $fn: 'NOW' }])).toThrow(/build an expression with filter/);
  });

  it('an_executable_operand_rides_the_ext_type_1_extension', () => {
    // The operand VALUE rides ext type 1, but its map KEY is still a named
    // field: the spelling `created_at` interns through the dictionary —
    // here minted 17 by the one-shot op-61 touch hook — and lowers to the
    // same bin1(17) key the byte asserts pin.
    const scope = deliveredScope((names) => {
      expect(names).toEqual(['created_at']);
      const minted = new Map<string, bigint>();
      minted.set('created_at', 17n);
      return minted;
    });
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: { i: { insert_into: 'users', values: [{ created_at: filter.fn('NOW') }] } },
      }),
      { dictionary: scope as unknown as BridgeDictionary },
    ) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
    const rows = (lowered.batch.queries['0']?.op as Record<string, unknown>)['records_idmsgpack'] as Uint8Array[];
    const row = rows[0] as Uint8Array;
    // map1 { bin[17]: ext type 1 over the numeric FilterValue frame } — the
    // ext payload is the frame, in the writer's canonical shortest header.
    const frameWriter = new WireWriter();
    sliceCodec().write(frameWriter, 'FilterValue', { variant: 'FnCall', call: 'NOW' }, 64);
    const frame = frameWriter.finish();
    expect(row[0]).toBe(0x81);
    expect(row[1]).toBe(0xc4);
    expect(row[2]).toBe(0x01);
    expect(row[3]).toBe(17);
    expect(row.length).toBeGreaterThan(frame.length + 4);
    expect(row.subarray(row.length - frame.length)).toEqual(frame);
    expect(row[row.length - frame.length - 1]).toBe(1); // ext type 1
    // Canonical shortest ext header: fixext (marker, type) for 1/2/4/8/16
    // bytes, else ext8 (c7, len, type) up to 255 bytes, else ext16 (c8, len16, type).
    const fixed = [1, 2, 4, 8, 16].includes(frame.length);
    const headerSize = fixed ? 2 : frame.length <= 0xff ? 3 : 4;
    const headerStart = row.length - frame.length - headerSize;
    expect([0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xc7, 0xc8, 0xc9]).toContain(row[headerStart]);
  });

  it('a_row_encodes_a_float_as_f64_and_a_bigint_above_i64_max_as_uint', () => {
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: {
          i: insert('users', [{ n: 7, active: 1.5, address: 18446744073709551615n }]),
        },
      }),
      { dictionary: deliveredScope() as unknown as BridgeDictionary },
    ) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
    const rows = (lowered.batch.queries['0']?.op as Record<string, unknown>)['records_idmsgpack'] as Uint8Array[];
    expect(hexOfBytes(rows[0] as Uint8Array)).toBe(
      '83c4010107c40109cb3ff8000000000000c40111' + `cf${'f'.repeat(16)}`,
    );
  });

  it('an_executable_operand_in_a_row_keeps_the_enclosing_dictionary_ctx', () => {
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: {
          i: insert('users', [{ n: filter.fn('NOW', [filter.ref('address')]) }]),
        },
      }),
      { dictionary: deliveredScope() as unknown as BridgeDictionary },
    ) as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
    const rows = (lowered.batch.queries['0']?.op as Record<string, unknown>)['records_idmsgpack'] as Uint8Array[];
    const parsed = readWriteDVal(new StrictReader(rows[0] as Uint8Array), 'InsertOp row') as {
      entries: { key: bigint; value: { extType: number; data: Uint8Array } }[];
    };
    expect(parsed.entries).toHaveLength(1);
    const entry = parsed.entries[0]!;
    expect(entry.key).toBe(1n);
    expect(entry.value.extType).toBe(1);
    expect(entry.value.data).toBeInstanceOf(Uint8Array);
    const reader = new StrictReader(entry.value.data);
    const operand = sliceCodec().read(reader, 'FilterValue', 64);
    reader.finish();
    expect(operand).toEqual({
      variant: 'FnCall',
      call: { variant: 'Complex', name: 'NOW', args: [{ variant: 'FieldRef', path: [17n] }] },
    });
  });

  it('an_event_reference_lowers_to_the_reactive_operand_in_rows_and_filters', () => {
    const lowered = lowerDbRequest(
      executeRoot({
        id: 1,
        queries: {
          i: insert('users', [{ n: filter.event('key') }]),
          q: { from: 'users', when: filter.eq('n', filter.event('commit_version')) },
        },
      }),
      { dictionary: deliveredScope() as unknown as BridgeDictionary },
    ) as { batch: { queries: Record<string, { op: Record<string, unknown>; when?: unknown }> } };
    const rows = (lowered.batch.queries['0']?.op as Record<string, unknown>)['records_idmsgpack'] as Uint8Array[];
    const parsed = readWriteDVal(new StrictReader(rows[0] as Uint8Array), 'InsertOp row') as {
      entries: { key: bigint; value: { extType: number; data: Uint8Array } }[];
    };
    const reader = new StrictReader(parsed.entries[0]!.value.data);
    expect(sliceCodec().read(reader, 'FilterValue', 64)).toEqual({ variant: 'Reactive', field: 2 });
    expect(lowered.batch.queries['1']?.when).toMatchObject({ value: { variant: 'Reactive', field: 3 } });
  });
});
