/**
 * Round C4e adapter tests: the `FilterValue` adapter over the 13 FIXED ids,
 * pinned by `converted/read_side/filter/filter_value_tests.rs` (goldens
 * lines 6-40, the Binary bin rule lines 125-133). Every hex is recounted
 * next to its assertion.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { sliceDepthBudget, readSliceValue } from '../../../root/nested.js';
import { FILTER_VALUE_ADAPTER } from '../../impl/c4e/filter-value.js';

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed hex "${hex}"`);
  }
  return new Uint8Array(hex.match(/../g)!.map((pair) => Number.parseInt(pair, 16)));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function roundTrip(hex: string): unknown {
  const reader = new StrictReader(bytesOfHex(hex));
  const decoded = FILTER_VALUE_ADAPTER.read(reader, sliceDepthBudget());
  reader.finish();
  const writer = new WireWriter();
  FILTER_VALUE_ADAPTER.write(writer, decoded, sliceDepthBudget());
  expect(hexOf(writer.finish()), hex).toBe(hex);
  return decoded;
}

describe('FilterValue adapter (round C4e)', () => {
  it('every one of the 13 FIXED ids round trips its oracle golden', () => {
    const budget = sliceDepthBudget();
    // Oracle `filter_value_tests.rs` lines 7-98; recounts beside each.
    expect(roundTrip('00')).toEqual({ variant: 'Null' }); // 1 byte; 2 hex, even.
    expect(roundTrip('8101c3')).toEqual({ variant: 'Bool', value: true }); // 3 bytes; 6 hex.
    expect(roundTrip('810207')).toEqual({ variant: 'Int', value: 7 }); // 3 bytes; 6 hex.
    // Beyond-safe integers keep the generic decoder's bigint form
    // (`root/common.ts` `normalizeInt`): `81 02 cf 00 20 00 00 00 00 00 00
    // 02`: the canonical writer emits a POSITIVE i64 with the unsigned marker
    // (`cf` + 8 bytes) = 9007199254740994 (2^53 + 2). Recount #1: 2 + 1 + 8 = 11
    // bytes. Recount #2: 22 hex digits, even.
    expect(roundTrip('8102cf0020000000000002')).toEqual({
      variant: 'Int', value: 9007199254740994n,
    });
    expect(roundTrip('8103cb3ff8000000000000')).toEqual({ variant: 'Float', value: 1.5 }); // 9 bytes; 18 hex.
    expect(roundTrip('8104c4020102')).toEqual({ variant: 'Binary', value: new Uint8Array([1, 2]) }); // 6 bytes; 12 hex.
    expect(roundTrip('8105a178')).toEqual({ variant: 'String', value: 'x' }); // 4 bytes; 8 hex.
    expect(roundTrip('81069100')).toEqual({ variant: 'Array', value: [{ variant: 'Null' }] }); // 4 bytes; 8 hex.
    // FieldRef id 7 payload {0: Target}: Source = the nonempty nonzero
    // field-id path [1] = `91 01`. Recount: 2 + 2 + 3 = 7 bytes; 14 hex.
    expect(roundTrip('810781009101')).toEqual({ variant: 'FieldRef', path: [1n] }); // 7 bytes; 14 hex.
    // FieldTarget output form `{0: slot}`: slot 5 = `81 00 05`. Recount:
    // 2 + 2 + 3 = 7 bytes; 14 hex.
    expect(roundTrip('81078100810005')).toEqual({ variant: 'FieldRef', path: { output: 5n } }); // 7 bytes; 14 hex.
    // FieldTarget record identity `{1: nil}` = `81 01 c0`. Recount:
    // 2 + 2 + 3 = 7 bytes; 14 hex.
    expect(roundTrip('810781008101c0')).toEqual({ variant: 'FieldRef', path: { identity: true } }); // 7 bytes; 14 hex.
    // QueryRef id 8 payload = the bare RefStep {0: op, 1: steps}; minimal
    // frame op 0, empty steps = `82 00 00 01 90`. Recount: 2 + 5 = 7 bytes;
    // 14 hex.
    expect(roundTrip('81088200000190')).toEqual({ variant: 'QueryRef', op: 0n, steps: [] }); // 7 bytes; 14 hex.
    expect(roundTrip('810981008100a34e4f57')).toEqual({ variant: 'FnCall', call: 'NOW' }); // 9 bytes; 18 hex.
    expect(roundTrip('810a81008200000191810201')).toEqual({
      variant: 'Expr',
      expr: { op: 'add', args: [{ variant: 'Int', value: 1 }] },
    }); // 12 bytes; 24 hex.
    expect(roundTrip('810b81008300810981009101' + '018105a37965730200')).toEqual({
      variant: 'Cond',
      cond: {
        if: { variant: 'is_null', field: [1n] },
        then: { variant: 'String', value: 'yes' },
        else: { variant: 'Null' },
      },
    }); // 24 bytes; 48 hex (the is_null filter path is the numeric [1]).
    // Param id 12 payload {0: BindingSlot}: slot 5 = `05`. Recount:
    // 2 + 2 + 1 = 5 bytes; 10 hex.
    expect(roundTrip('810c810005')).toEqual({ variant: 'Param', slot: 5n }); // 5 bytes; 10 hex.
    // LiteralKey id 13 payload {0: FieldId}: field 44 = `2c`. Recount:
    // 2 + 2 + 1 = 5 bytes; 10 hex.
    expect(roundTrip('810d81002c')).toEqual({ variant: 'LiteralKey', key: 44n }); // 5 bytes; 10 hex.
    // Navigation id 14 payload {0: [Row10NavStep...]}: one step {0: field 1}
    // = `91 81 00 01`. Recount: 2 + 2 + 4 = 8 bytes; 16 hex.
    expect(roundTrip('810e810091810001')).toEqual({ variant: 'Navigation', steps: [{ field: 1n }] }); // 8 bytes; 16 hex.
    // LiteralDocument id 15 payload {0: DVal}: the document map {1: "y"}
    // with the canonical K(1) = `c4 01 01` key = `81 c4 01 01 a1 79`.
    // Recount: 2 + 2 + 6 = 10 bytes; 20 hex.
    expect(roundTrip('810f810081c401 01a179'.replaceAll(' ', ''))).toEqual({
      variant: 'LiteralDocument',
      value: { entries: [{ key: 1n, value: 'y' }] },
    }); // 10 bytes; 20 hex.
    // Reactive id 16 payload {0: event member 2 (key)}. Recount:
    // 2 + 2 + 1 = 5 bytes; 10 hex.
    expect(roundTrip('8110810002')).toEqual({ variant: 'Reactive', field: 2 }); // 5 bytes; 10 hex.
    expect(budget).toBeGreaterThan(0);
  });

  it('the Binary payload accepts only the bin form (oracle lines 125-133)', () => {
    // `81 04 92 01 02`: an ARRAY of integers at id 4 is the `decode` class
    // (oracle line 131). Recount #1: `81` `04` `92` `01` `02` = 5 bytes.
    // Recount #2: 5 bytes = 10 hex digits, even.
    expect(() => roundTrip('8104920102')).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('QueryRef decodes the populated steps member and re-encodes it', () => {
    // Hand-derived (query_ref.rs RefStep: member 0 op, member 1 steps): the
    // steps [{1: index 0}] = `91 81 01 00`, op 0:
    // `81 08 82 00 00 01 91 81 01 00` = map(1){8: map(2){0:0, 1:[{1:0}]}}.
    // Recount #1: 2 + (1 + 1 + 1 + 1 + 4) = 10 bytes. Recount #2: 20 hex.
    expect(roundTrip('81088200000191810100')).toEqual({
      variant: 'QueryRef', op: 0n, steps: [{ index: 0n }],
    });
    // A signed (IndexFromEnd) step is REFUSED in the reference context
    // (`query_ref.rs` StrictRefStepVisitor: tag 1 maps through the strict
    // `Unsigned` visitor, lines 394-435 — a signed marker is
    // INVALID_IDENTIFIER): step {1: -1} = `81 01 ff`.
    // The frame `81 08 82 00 00 01 91 81 01 ff` is 10 bytes; 20 hex.
    expect(() => roundTrip('810882000001918101ff'))
      .toThrowError(expect.objectContaining({ kind: 'invalid-identifier' }));
    // Rust oracle vectors, byte-identical both directions:
    // `filter-value-query-ref-projected-column` `81 08 82 00 00 01 91 81 04 2a`
    // = QueryRef { op: 0, steps: [{ projectedColumn: 42 }] }; 10 bytes; 20 hex.
    expect(roundTrip('8108820000019181042a')).toEqual({
      variant: 'QueryRef', op: 0n, steps: [{ projectedColumn: 42n }],
    });
    // `filter-value-query-ref` `81 08 82 00 00 01 93 81 01 00 81 00 11 81 00 cd 01 2c`
    // = QueryRef { op: 0, steps: [{ index: 0 }, { field: 17 }, { field: 300 }] };
    // 17 bytes; 34 hex, even.
    expect(roundTrip('810882000001938101008100118100cd012c')).toEqual({
      variant: 'QueryRef', op: 0n, steps: [{ index: 0n }, { field: 17n }, { field: 300n }],
    });
    // The Rust reject vectors (design §A: all identifiers are unsigned
    // integers, a decimal-string alias is NOT a field id):
    // `reject-filter-value-query-ref-named-alias` `81 08 81 00 a1 71` (a
    // string op slot; the RefStep `Unsigned` visitor, query_ref.rs 437-508,
    // refuses a string with INVALID_IDENTIFIER) and
    // `reject-filter-value-query-ref-signed-op-slot` `81 08 82 d0 00 01 90`
    // (a signed member-0 key) are both the `invalid-identifier` class; 6 and
    // 10 bytes respectively, even hex lengths.
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('81088100a171')), sliceDepthBudget()))
      .toThrowError(expect.objectContaining({ kind: 'invalid-identifier' }));
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('810882d0000190')), sliceDepthBudget()))
      .toThrowError(expect.objectContaining({ kind: 'invalid-identifier' }));
    // `reject-filter-value-query-ref-signed-index` `81 08 82 00 00 01 91 81
    // 01 d0 05` (a signed step index; StrictRefStep tag 1 maps through the
    // strict `Unsigned` visitor) is `invalid-identifier` too.
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('810882000001918101d005')), sliceDepthBudget()))
      .toThrowError(expect.objectContaining({ kind: 'invalid-identifier' }));
  });

  it('the row-10 Navigation admits {1: i64} steps and refuses other variants', () => {
    const budget = sliceDepthBudget();
    // {1: -1} (IndexFromEnd) = `81 01 ff`; steps [{...}] = `91 81 01 ff`;
    // frame `81 0e 81 00 91 81 01 ff` = 8 bytes; 16 hex.
    expect(roundTrip('810e8100918101ff')).toEqual({
      variant: 'Navigation', steps: [{ indexFromEnd: -1n }],
    }); // 8 bytes; 16 hex.
    // The bare `all` id 2 at a step site is refused (Row10NavStepDe admits
    // ONLY the one-entry maps): step `02` -> frame `81 0e 81 00 91 02`,
    // 6 bytes; 12 hex.
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('810e81009102')), budget))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('FnCall Complex with EMPTY args round trips (oracle-pinned)', () => {
    // Oracle `fn_call_tests.rs` line 25-27 (COMPLEX_COALESCE_NUMERIC,
    // `81 01 81 00 a8 "COALESCE"`, empty args skipped) wrapped in the
    // `FilterValue` id 9 frame + the `Single` map {0: ...} (pinned by
    // `filter_value_tests.rs` case id 9, line 56).
    // `81 09` + `81 00` + `81 01` + `81 00` + `a8` + 8 bytes "COALESCE".
    // Recount #1: 2 + 2 + 2 + 2 + 1 + 8 = 17 bytes. Recount #2: 34 hex
    // digits, even.
    expect(roundTrip('8109810081018100a8434f414c45534345')).toEqual({
      variant: 'FnCall',
      call: { variant: 'Complex', name: 'COALESCE', args: [] },
    });
    // NOTE: `Complex` with NONEMPTY args is implemented (the derived member
    // grammar of `fn_call.rs` lines 29-33: member id 1 = the args array) but
    // NOT oracle-pinned — `fn_call_tests.rs` line 43 says the nonempty-args
    // oracle is omitted because its `FilterValue` payload is unconverted —
    // so it carries NO byte test here (reported, per the seed rule).
  });

  it('the enum-site classes match the hand-written decoder', () => {
    const budget = sliceDepthBudget();
    const rejects: readonly [string, WireStrictError['kind']][] = [
      ['01', 'invalid-shape'], // bare payload-variant id 1 (decoder lines 351-359); 1 byte.
      ['0d', 'invalid-shape'], // bare id 13 of a payload variant (decoder `unit`: ids 1..=16 are invalid-shape). 1 byte.
      ['11', 'invalid-identifier'], // bare id 17 beyond the declared 16 variants. 1 byte.
      ['80', 'invalid-shape'], // empty map. 1 byte.
      ['c0', 'invalid-shape'], // nil at the site. 1 byte.
      ['90', 'invalid-shape'], // empty array at the site. 1 byte.
    ];
    for (const [hex, kind] of rejects) {
      expect(
        () => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex(hex)), budget),
        hex,
      ).toThrowError(expect.objectContaining({ kind }));
    }
  });

  it('the Single payload map is STRICT (unknown member ids refuse)', () => {
    const budget = sliceDepthBudget();
    // An unknown member id is `invalid-identifier` (decoder SingleVisitor
    // line 250): FieldRef payload {1: nil, 0: [1]}. Frame
    // `81 07 82 01 c0 00 91 01`; 9 bytes; 18 hex, even.
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('81078201c00091 01'.replaceAll(' ', ''))), budget))
      .toThrowError(expect.objectContaining({ kind: 'invalid-identifier' }));
    // A repeated id 0 is `decode` (`81 07 82 00 90 00 91 a1 78`); 9 bytes; 18 hex.
    expect(() => FILTER_VALUE_ADAPTER.read(
      new StrictReader(bytesOfHex('81078200900091a178')),
      budget,
    )).toThrowError(expect.objectContaining({ kind: 'decode' }));
    // A missing id 0 is `decode` (`81 07 80`); 3 bytes; 6 hex.
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('810780')), budget))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // A positional array payload is `positional-struct` (`81 07 90`): the numeric `Single<T>`
    // payload goes through `StrictIds::deserialize_struct` (strict_ids.rs 91-110); 3 bytes; 6 hex.
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('810790')), budget))
      .toThrowError(expect.objectContaining({ kind: 'positional-struct' }));
  });

  it('the write direction rejects wrong named-form values', () => {
    const writer = new WireWriter();
    const budget = sliceDepthBudget();
    expect(() => FILTER_VALUE_ADAPTER.write(writer, { variant: 'Bool' }, budget)).toThrowError(TypeError);
    expect(() => FILTER_VALUE_ADAPTER.write(writer, { variant: 'Bool', value: 3 }, budget)).toThrowError(TypeError);
    expect(() => FILTER_VALUE_ADAPTER.write(writer, { variant: 'Bogus' }, budget)).toThrowError(TypeError);
    expect(() => FILTER_VALUE_ADAPTER.write(writer, null, budget)).toThrowError(TypeError);
    // The `Null` named form with an extra key fails closed.
    expect(() => FILTER_VALUE_ADAPTER.write(writer, { variant: 'Null', extra: 1 }, budget)).toThrowError(TypeError);
    // A NON-array `args` member of the FnCall Complex form fails closed
    // (round C4e correction: it must not be silently treated as empty).
    expect(() => FILTER_VALUE_ADAPTER.write(writer, {
      variant: 'FnCall', call: { variant: 'Complex', name: 'f', args: 'x' },
    }, budget)).toThrowError(TypeError);
  });

  it('the depth budget is handed on: an over-deep Array chain fails with decode', () => {
    // The shared recursive-component depth check runs through the SLICE
    // CODEC entry (`readSliceValue(reader, 'FilterValue', budget)`), not
    // the raw adapter `.read`, so the named-graph budget policy is
    // exercised. build(n) wraps n Array frames around one Null leaf, so the
    // chain holds n + 1 FilterValue frames and the leaf is handed
    // budget - n; the chain decodes exactly when n <= budget - 1 (one level
    // per frame).
    const budget = sliceDepthBudget();
    const build = (wrappers: number): string => {
      let hex = '00'; // the Null leaf
      for (let i = 0; i < wrappers; i += 1) {
        hex = `810691${hex}`; // Array frame: map(1) {6: [inner]} adds 4 bytes
      }
      return hex;
    };
    const over = build(budget); // budget + 1 frames: the leaf gets 0.
    // Recount: each level adds 4 bytes (81 06 91), so the frame is
    // 4*budget+1 bytes; the hex length is even by construction.
    expect(over.length % 2).toBe(0);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(over)), 'FilterValue', budget))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // At the boundary (budget frames, budget - 1 wrappers) the leaf gets 1
    // and the chain decodes.
    const at = build(budget - 1);
    expect(at.length % 2).toBe(0);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(at)), 'FilterValue', budget)).not.toThrow();
  });
});

// ── lane #2618: the reply context of the hand-written payloads ──────────────
//
// (a) an unknown payload member is skipped whole in a reply, (b) a REPEAT of
// the same unknown id stays the `decode` class (in readSingleMap AND in the
// QueryRef `RefStep` map), and (c) the skip bound is the physical
// 256-container budget: 256 nested containers decode, 257 refuse.

/** Frame bytes: the one-entry enum map `{id: payload}`, payload written. */
function payloadFrame(id: number, payload: (writer: WireWriter) => void): Uint8Array {
  const writer = new WireWriter();
  writer.writeMapHeader(1);
  writer.writeUnsigned(id);
  payload(writer);
  return writer.finish();
}

/** `'91' * k + 'c0'`: k nested one-element arrays over a nil leaf, so
 * exactly k containers; built with the writer. */
function nestedArrays(writer: WireWriter, k: number): void {
  const build = (remaining: number): void => {
    if (remaining === 0) {
      writer.writeNil();
      return;
    }
    writer.writeArrayHeader(1);
    build(remaining - 1);
  };
  build(k);
}

describe('FilterValue reply tolerance (lane #2618)', () => {
  it('a reply skips an unknown Single payload member; its duplicate refuses', () => {
    const read = (bytes: Uint8Array, budget = 8, reply = true): unknown => {
      const reader = new StrictReader(bytes);
      const decoded = reply
        ? reader.inReplyScope((r) => FILTER_VALUE_ADAPTER.read(r, budget))
        : FILTER_VALUE_ADAPTER.read(reader, budget);
      reader.finish();
      return decoded;
    };
    // FieldRef (id 7) payload {0: [1], 9: nil}: the unknown member 9 skips.
    const once = payloadFrame(7, (writer) => {
      writer.writeMapHeader(2);
      writer.writeUnsigned(0);
      writer.writeArrayHeader(1);
      writer.writeUnsigned(1);
      writer.writeUnsigned(9);
      writer.writeNil();
    });
    expect(read(once)).toEqual({ variant: 'FieldRef', path: [1n] });
    // STRICT keeps the `invalid-identifier` refusal (unchanged requests).
    expect(() => read(once, 8, false)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'invalid-identifier' }),
    );
    // The SAME unknown id twice is `decode` even in the reply.
    const twice = payloadFrame(7, (writer) => {
      writer.writeMapHeader(3);
      writer.writeUnsigned(0);
      writer.writeArrayHeader(1);
      writer.writeUnsigned(1);
      writer.writeUnsigned(9);
      writer.writeNil();
      writer.writeUnsigned(9);
      writer.writeNil();
    });
    expect(() => read(twice)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });

  it('QueryRef: a reply skips an unknown RefStep member; its duplicate refuses', () => {
    const read = (bytes: Uint8Array, reply = true): unknown => {
      const reader = new StrictReader(bytes);
      const decoded = reply
        ? reader.inReplyScope((r) => FILTER_VALUE_ADAPTER.read(r, 8))
        : FILTER_VALUE_ADAPTER.read(reader, 8);
      reader.finish();
      return decoded;
    };
    // QueryRef (id 8) RefStep {0: op 1, 1: steps [], 9: nil}: skips.
    const once = payloadFrame(8, (writer) => {
      writer.writeMapHeader(3);
      writer.writeUnsigned(0);
      writer.writeUnsigned(1);
      writer.writeUnsigned(1);
      writer.writeArrayHeader(0);
      writer.writeUnsigned(9);
      writer.writeNil();
    });
    expect(read(once)).toEqual({ variant: 'QueryRef', op: 1n, steps: [] });
    // STRICT refuses the unknown member with `decode` (unchanged requests).
    expect(() => read(once, false)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    // The SAME unknown id twice is `decode` even in the reply.
    const twice = payloadFrame(8, (writer) => {
      writer.writeMapHeader(4);
      writer.writeUnsigned(0);
      writer.writeUnsigned(1);
      writer.writeUnsigned(1);
      writer.writeArrayHeader(0);
      writer.writeUnsigned(9);
      writer.writeNil();
      writer.writeUnsigned(9);
      writer.writeNil();
    });
    expect(() => read(twice)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });

  it('the reply skip bound is the 256-container budget: 256 decode, 257 refuse', () => {
    // The unknown member 9 of a FieldRef Single payload carries k nested
    // containers over a nil leaf; the skip bound is the TOTAL physical
    // ledger, independent of the adapter budget, so the adapter budget
    // below is the real sliceDepthBudget() and the two open maps (the enum
    // envelope and the payload map) count too: 254 containers decode
    // (256 total), 255 refuse (257 total) with `decode`.
    const budget = sliceDepthBudget();
    const frame = (containers: number): Uint8Array =>
      payloadFrame(7, (writer) => {
        writer.writeMapHeader(2);
        writer.writeUnsigned(0);
        writer.writeArrayHeader(1);
        writer.writeUnsigned(1);
        writer.writeUnsigned(9);
        nestedArrays(writer, containers);
      });
    expect(() => new StrictReader(frame(MAX_SKIP_DEPTH - 2)).inReplyScope((r) => FILTER_VALUE_ADAPTER.read(r, budget))).not.toThrow();
    expect(() => new StrictReader(frame(MAX_SKIP_DEPTH - 1)).inReplyScope((r) => FILTER_VALUE_ADAPTER.read(r, budget)))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('a reply skips an unknown BIGINT u64 member of a Single payload; strict and its duplicate refuse', () => {
    // Rust grammar (read/filter_value_decoder.rs `Single<T>` visitor): the
    // member keys are plain u64, so a NEWER server may add an optional
    // member whose id exceeds Number.MAX_SAFE_INTEGER — `readIdentifier`
    // delivers it as `bigint` and the reply skips it; the strict read stays
    // `invalid-identifier` and a REPEAT of the same bigint id stays `decode`.
    const BIG = 0xffff_ffff_ffff_ffffn; // u64::MAX
    const read = (bytes: Uint8Array, reply = true): unknown => {
      const reader = new StrictReader(bytes);
      const decoded = reply
        ? reader.inReplyScope((r) => FILTER_VALUE_ADAPTER.read(r, 8))
        : FILTER_VALUE_ADAPTER.read(reader, 8);
      reader.finish();
      return decoded;
    };
    // FieldRef (id 7) payload {0: [1], u64::MAX: nil}: the bigint key skips.
    const once = payloadFrame(7, (writer) => {
      writer.writeMapHeader(2);
      writer.writeUnsigned(0);
      writer.writeArrayHeader(1);
      writer.writeUnsigned(1);
      writer.writeUnsigned(BIG);
      writer.writeNil();
    });
    expect(read(once)).toEqual({ variant: 'FieldRef', path: [1n] });
    // STRICT keeps the `invalid-identifier` refusal (unchanged requests).
    expect(() => read(once, false)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'invalid-identifier' }),
    );
    // The SAME bigint id twice is `decode` even in the reply.
    const twice = payloadFrame(7, (writer) => {
      writer.writeMapHeader(3);
      writer.writeUnsigned(0);
      writer.writeArrayHeader(1);
      writer.writeUnsigned(1);
      writer.writeUnsigned(BIG);
      writer.writeNil();
      writer.writeUnsigned(BIG);
      writer.writeNil();
    });
    expect(() => read(twice)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });

  it('a reply skips an unknown BIGINT u64 RefStep member; strict and its duplicate refuse', () => {
    // Rust grammar (read/core/query_ref.rs `RefStepVisitor`): keys are
    // `Unsigned(field)` (plain u64); the tolerant reply arm skips an unknown
    // reference field, the duplicate check is UNCONDITIONAL and the request
    // decode keeps refusing (the `decode` class).
    const BIG = 0xffff_ffff_ffff_ffffn;
    const read = (bytes: Uint8Array, reply = true): unknown => {
      const reader = new StrictReader(bytes);
      const decoded = reply
        ? reader.inReplyScope((r) => FILTER_VALUE_ADAPTER.read(r, 8))
        : FILTER_VALUE_ADAPTER.read(reader, 8);
      reader.finish();
      return decoded;
    };
    // QueryRef (id 8) RefStep {0: op 1, 1: steps [], u64::MAX: nil}: skips.
    const once = payloadFrame(8, (writer) => {
      writer.writeMapHeader(3);
      writer.writeUnsigned(0);
      writer.writeUnsigned(1);
      writer.writeUnsigned(1);
      writer.writeArrayHeader(0);
      writer.writeUnsigned(BIG);
      writer.writeNil();
    });
    expect(read(once)).toEqual({ variant: 'QueryRef', op: 1n, steps: [] });
    // STRICT refuses the unknown bigint member with `decode` (unchanged
    // requests).
    expect(() => read(once, false)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    // The SAME bigint id twice is `decode` even in the reply.
    const twice = payloadFrame(8, (writer) => {
      writer.writeMapHeader(4);
      writer.writeUnsigned(0);
      writer.writeUnsigned(1);
      writer.writeUnsigned(1);
      writer.writeArrayHeader(0);
      writer.writeUnsigned(BIG);
      writer.writeNil();
      writer.writeUnsigned(BIG);
      writer.writeNil();
    });
    expect(() => read(twice)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });
});
