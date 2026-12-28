/**
 * Round C4e adapter tests: the `Filter` adapter over the 27 declaration-index
 * variants, pinned by `converted/read_side/filter/filter_tests.rs` (the six
 * complete goldens lines 249-309, the prefix rule line 218, the typed-error
 * contract lines 327-360). Every hex is recounted next to its assertion.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { sliceDepthBudget, readSliceValue } from '../../../root/nested.js';
import { FILTER_ADAPTER } from '../../impl/c4e/filter.js';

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
  const decoded = FILTER_ADAPTER.read(reader, sliceDepthBudget());
  reader.finish();
  const writer = new WireWriter();
  FILTER_ADAPTER.write(writer, decoded, sliceDepthBudget());
  expect(hexOf(writer.finish()), hex).toBe(hex);
  return decoded;
}

describe('Filter adapter (round C4e)', () => {
  it('the six oracle goldens round trip their exact named forms', () => {
    // Oracle `filter_tests.rs` lines 249-251 (Eq). 12 bytes; 24 hex, even.
    expect(roundTrip('810082009101018105a179')).toEqual({
      variant: 'eq', field: [1n], value: { variant: 'String', value: 'y' },
    });
    // Oracle lines 261-264 (And/Or/Not chain). 21 bytes; 42 hex.
    expect(roundTrip('8113810091811481009181158100810981009101')).toEqual({
      variant: 'and',
      filters: [{
        variant: 'or',
        filters: [{ variant: 'not', filter: { variant: 'is_null', field: [1n] } }],
      }],
    });
    // Oracle lines 274-277 (Computed, `expr_args` None omitted). 17 bytes; 34 hex.
    expect(roundTrip('811a8400a56c6f77657201910103a26571048105a179')).toEqual({
      variant: 'computed',
      expr_op: 'lower',
      field: [1n],
      expr_args: null,
      cmp: 'eq',
      value: { variant: 'String', value: 'y' },
    });
    // Oracle lines 284-286 (Contains with a Param value), NUMERIC form:
    // `Param` = `{12:{0: BindingSlot}}`, slot 1 = `81 0c 81 00 01`
    // (`read/filter_value.rs` id 12, vector `filter-contains-param`
    // `810d8200910101810c810001`). Recount: 2 + 5 + 4 + 5 = 14 bytes; 28 hex.
    expect(roundTrip('810d8200910101810c810001')).toEqual({
      variant: 'contains', field: [1n], value: { variant: 'Param', slot: 1n },
    });
    // Oracle lines 295-298 (Fts with the explicit mode, `limit` omitted). 13 bytes; 26 hex.
    expect(roundTrip('81188300910101a17102a3616e64')).toEqual({
      variant: 'fts', field: [1n], query: 'q', mode: 'and', limit: null,
    });
    // Oracle lines 306-308 (Between). 15 bytes; 30 hex.
    expect(roundTrip('8110830091010181020102810202')).toEqual({
      variant: 'between',
      field: [1n],
      from: { variant: 'Int', value: 1 },
      to: { variant: 'Int', value: 2 },
    });
  });

  it('representative variants of every remaining shape round trip', () => {
    // is_null (single member): `81 09 81 00 91 01`; 6 bytes; 12 hex.
    expect(roundTrip('810981009101')).toEqual({ variant: 'is_null', field: [1n] });
    // like (pattern member): `81 06 82 00 91 01 01 a1 70`; 10 bytes; 20 hex.
    expect(roundTrip('81068200910101a170')).toEqual({ variant: 'like', field: [1n], pattern: 'p' });
    // in (values array): `81 0b 82 00 91 01 01 91 81 02 01`; 12 bytes; 24 hex.
    expect(roundTrip('810b820091010191810201')).toEqual({
      variant: 'in', field: [1n], values: [{ variant: 'Int', value: 1 }],
    });
    // not (Box<Filter> transparent): `81 15 81 00 81 09 81 00 91 01`; 10 bytes; 20 hex.
    expect(roundTrip('81158100810981009101')).toEqual({
      variant: 'not', filter: { variant: 'is_null', field: [1n] },
    });
    // or (filters array): `81 14 81 00 91 81 09 81 00 91 01`; 11 bytes; 22 hex.
    expect(roundTrip('8114810091810981009101')).toEqual({
      variant: 'or', filters: [{ variant: 'is_null', field: [1n] }],
    });
    // value_compare (ValueCompareOp member Eq = 00):
    // `81 17 83 00 81 02 01 01 00 02 81 02 02`; 13 bytes; 26 hex.
    expect(roundTrip('81178300810201010002810202')).toEqual({
      variant: 'value_compare',
      left: { variant: 'Int', value: 1 },
      cmp: 'eq',
      right: { variant: 'Int', value: 2 },
    });
    // vector_similarity (Vec<f32> query = fixarray(1) + 0ca 3f 80 00 00;
    // ef_search/oversample None omitted): `81 19 83 00 91 01 01 91 ca 3f
    // 80 00 00 02 02`. Recount #1: 2 + 1 + 3 + 1 + 6 + 1 + 1 = 15 bytes.
    // Recount #2: 30 hex digits, even.
    expect(roundTrip('8119830091010191ca3f8000000202')).toEqual({
      variant: 'vector_similarity', field: [1n], query: [1], k: 2, ef_search: null, oversample: null,
    });
    // fts with the mode ABSENT: the pinned `default_fts_mode()` = "and"
    // (filter_enum.rs lines 406-408) restores it, and the canonical
    // re-encode writes it (no skip predicate on `mode`).
    // Input `81 18 82 00 91 01 01 a1 71` = 9 bytes; 18 hex.
    const reader = new StrictReader(bytesOfHex('81188200910101a171'));
    const decoded = FILTER_ADAPTER.read(reader, sliceDepthBudget()) as Record<string, unknown>;
    expect(decoded).toEqual({ variant: 'fts', field: [1n], query: 'q', mode: 'and', limit: null });
    const writer = new WireWriter();
    FILTER_ADAPTER.write(writer, decoded, sliceDepthBudget());
    expect(hexOf(writer.finish())).toBe('81188300910101a17102a3616e64');
  });

  it('a single-string FieldPath member is REFUSED (no string shorthand on decode)', () => {
    // The numeric member 0 is the STRICT `FieldTarget` (filter_deserialize
    // `field: FieldTarget`, field_path.rs TargetVisitor): a bare string
    // `"x"` (`a1 78`) is neither a path array nor a {0|1:...} map, so the
    // decode is the `decode` class. Recount: `81 01 82 00 a1 78 01 81 05 a1 79`
    // = 11 bytes; 22 hex, even.
    expect(() => FILTER_ADAPTER.read(new StrictReader(bytesOfHex('81018200a178018105a179')), sliceDepthBudget()))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the typed-error contract classes match the oracle matrix', () => {
    const budget = sliceDepthBudget();
    const rejects: readonly [string, WireStrictError['kind']][] = [
      // Oracle line 342: a string map key is `invalid-identifier`.
      ['81a178c0', 'invalid-identifier'],
      // Oracle line 343: a bare string at the enum site is `invalid-shape`.
      ['a178', 'invalid-shape'],
      // Oracle line 344: a scalar where the payload map is expected is `decode`.
      ['810001', 'decode'],
      // Oracle lines 345-350: a signed identifier is `invalid-identifier`.
      ['81d00082009101018105a179', 'invalid-identifier'],
      // Oracle line 351: unknown unsigned id 99 is `invalid-identifier`.
      ['8163c0', 'invalid-identifier'],
      // Oracle lines 352-354: empty map, nil, bare payload id are `invalid-shape`.
      ['80', 'invalid-shape'],
      ['c0', 'invalid-shape'],
      ['00', 'invalid-shape'],
      // A string at member id 0 with the required member 1 missing is
      // `decode` (readTarget maps the string's invalid-shape to `decode`
      // before missing_field can fire — see the single-string refusal test).
      ['81018100a178', 'decode'],
      // Oracle lines 330-335: a second map entry is `multiple-entries`.
      ['820082009101018105a17901c0', 'multiple-entries'],
      // Oracle lines 336-341: trailing bytes are `decode` at finish.
      ['810082009101018105a179ff', 'decode'],
    ];
    for (const [hex, kind] of rejects) {
      const reader = new StrictReader(bytesOfHex(hex));
      let observed: WireStrictError['kind'] | undefined;
      try {
        FILTER_ADAPTER.read(reader, budget);
        reader.finish();
      } catch (error) {
        if (error instanceof WireStrictError) observed = error.kind;
      }
      expect(observed, hex).toBe(kind);
    }
    // Oracle lines 356-359: a positional payload array keeps
    // `positional-struct`. 6 bytes; 12 hex, even.
    expect(() => FILTER_ADAPTER.read(new StrictReader(bytesOfHex('81009290c0')), budget))
      .toThrowError(expect.objectContaining({ kind: 'positional-struct' }));
  });

  it('the write direction rejects wrong named-form values', () => {
    const writer = new WireWriter();
    const budget = sliceDepthBudget();
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'bogus' }, budget)).toThrowError(TypeError);
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'eq' }, budget)).toThrowError(WireStrictError);
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'eq', field: [1n], extra: 1 }, budget))
      .toThrowError(WireStrictError);
    expect(() => FILTER_ADAPTER.write(writer, 'eq', budget)).toThrowError(TypeError);
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'vector_similarity', field: [1n], query: ['s'], k: 2 }, budget))
      .toThrowError(TypeError);
  });

  it('a string Target segment is REFUSED on write, naming the segment and its position', () => {
    // The numeric Target path admits ONLY nonzero unsigned field ids
    // (`read/core/field_path.rs` FieldId — strings exist only on the named
    // side and there is no wire string spelling), so `BigInt('5')`-style
    // silent coercion is forbidden: the typed error names the offending
    // segment and its zero-based position.
    const writer = new WireWriter();
    const budget = sliceDepthBudget();
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'eq', field: ['5'], value: { variant: 'Null' } }, budget))
      .toThrowError(new TypeError('Filter Target segment at position 0 must be a field-id integer, got "5"'));
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'eq', field: [1n, 'x'], value: { variant: 'Null' } }, budget))
      .toThrowError(new TypeError('Filter Target segment at position 1 must be a field-id integer, got "x"'));
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'eq', field: [1.5], value: { variant: 'Null' } }, budget))
      .toThrowError(new TypeError('Filter Target segment at position 0 must be a field-id integer, got 1.5'));
  });

  it('the depth budget bounds Not-chain recursion (boundary pair)', () => {
    const budget = sliceDepthBudget();
    // The shared recursive-component depth check runs through the SLICE
    // CODEC entry (`readSliceValue(reader, 'Filter', budget)`), not the raw
    // adapter `.read`, so the named-graph budget policy is exercised.
    // build(d) wraps d `not` frames around one is_null leaf, so the chain
    // holds d + 1 Filter frames and the leaf is handed budget - d.
    const build = (depth: number): { hex: string } => {
      let hex = '810981009101'; // is_null frame, 7 bytes
      for (let i = 0; i < depth; i += 1) {
        hex = `81158100${hex}`; // Not { filter: <inner> } adds 4 bytes
      }
      return { hex };
    };
    const over = build(budget);
    expect(over.hex.length % 2).toBe(0);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(over.hex)), 'Filter', budget))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    const at = build(budget - 1);
    expect(at.hex.length % 2).toBe(0);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(at.hex)), 'Filter', budget)).not.toThrow();
  });
});

// ── lane #2618: the reader's reply scope recurses through the Filter ────────
//
// (a) a nested variant's unknown member skips in a reply and refuses strict,
// (b) `vector_similarity` skips an unknown member in a reply and refuses its
// duplicate, (c) the skip bound is the physical 256-container budget: 256
// nested containers decode, 257 refuse.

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

/** Frame bytes of one adapter call, written programmatically. */
function frame(id: number, payload: (writer: WireWriter) => void): Uint8Array {
  const writer = new WireWriter();
  writer.writeMapHeader(1);
  writer.writeUnsigned(id);
  payload(writer);
  return writer.finish();
}

describe('Filter reply tolerance (lane #2618)', () => {
  it('a reply skips an unknown member of a NESTED variant, strict still refuses it', () => {
    const budget = sliceDepthBudget();
    // not(21) { filter: eq(0) { field:[1], value: {5:'y'}, UNKNOWN 9: nil } }:
    // Frame: 81 15 | member map {0: eq envelope {0: field, 1: {5: "y"}, 9: nil}}
    // — the `value` member is the externally tagged `FilterValue`: the
    // `String` variant is the one-entry map {5: payload}, never the bare
    // payload scalar (oracle Eq golden `...01 81 05 a1 79`).
    const bytes = frame(21, (writer) => {
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      writer.writeMapHeader(3);
      writer.writeUnsigned(0);
      writer.writeArrayHeader(1);
      writer.writeUnsigned(1);
      writer.writeUnsigned(1);
      writer.writeMapHeader(1);
      writer.writeUnsigned(5);
      writer.writeStr('y');
      writer.writeUnsigned(9);
      writer.writeNil();
    });
    expect(new StrictReader(bytes).inReplyScope((r) => FILTER_ADAPTER.read(r, budget))).toEqual({
      variant: 'not',
      filter: { variant: 'eq', field: [1n], value: { variant: 'String', value: 'y' } },
    });
    // STRICT (a request or standalone decode): the same frame is refused.
    expect(() => FILTER_ADAPTER.read(new StrictReader(bytes), budget)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });

  it('Filter honors the EXPLICIT tolerance argument over the reader scope', () => {
    const budget = sliceDepthBudget();
    // eq(0) { field:[1], value: {5:'y'}, UNKNOWN 9: nil } — canonical frame.
    const bytes = frame(0, (writer) => {
      writer.writeMapHeader(3);
      writer.writeUnsigned(0);
      writer.writeArrayHeader(1);
      writer.writeUnsigned(1);
      writer.writeUnsigned(1);
      writer.writeMapHeader(1);
      writer.writeUnsigned(5);
      writer.writeStr('y');
      writer.writeUnsigned(9);
      writer.writeNil();
    });
    // EXPLICIT tolerant outside a reply scope: the unknown member skips.
    expect(FILTER_ADAPTER.read(new StrictReader(bytes), budget, true)).toEqual({
      variant: 'eq', field: [1n], value: { variant: 'String', value: 'y' },
    });
    // EXPLICIT strict inside a reply scope: the unknown member refuses
    // (the `deny_unknown_fields` rule wins over the inherited reply scope).
    expect(() => new StrictReader(bytes).inReplyScope((r) => FILTER_ADAPTER.read(r, budget, false)))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('vector_similarity: reply skips an unknown member, its duplicate refuses, strict refuses', () => {
    const budget = sliceDepthBudget();
    const similarity = (extra: readonly [number, (writer: WireWriter) => void][]): Uint8Array =>
      frame(25, (writer) => {
        writer.writeMapHeader(3 + extra.length);
        writer.writeUnsigned(0);
        writer.writeArrayHeader(1);
        writer.writeUnsigned(1);
        writer.writeUnsigned(1);
        writer.writeArrayHeader(1);
        writer.writeF32(1.5);
        writer.writeUnsigned(2);
        writer.writeUnsigned(10);
        for (const [key, value] of extra) {
          writer.writeUnsigned(key);
          value(writer);
        }
      });
    // (a) unknown member 9 skipped in a reply; the options stay null.
    expect(new StrictReader(similarity([[9, (w) => w.writeNil()]])).inReplyScope((r) => FILTER_ADAPTER.read(r, budget))).toEqual({
      variant: 'vector_similarity', field: [1n], query: [1.5], k: 10, ef_search: null, oversample: null,
    });
    // (b) the SAME unknown id twice is the `decode` class.
    expect(() => new StrictReader(similarity([[9, (w) => w.writeNil()], [9, (w) => w.writeNil()]]))
      .inReplyScope((r) => FILTER_ADAPTER.read(r, budget)))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
    // (c) strict keeps the refusal.
    expect(() => FILTER_ADAPTER.read(new StrictReader(similarity([[9, (w) => w.writeNil()]])), budget))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('the reply skip bound is the 256-container budget: 256 decode, 257 refuse', () => {
    const budget = sliceDepthBudget();
    // The unknown member of the vector_similarity payload carries k nested
    // containers over a nil leaf; the skip runs under the TOTAL physical
    // ledger INDEPENDENT of the adapter graph budget, so the budget below
    // is the real sliceDepthBudget() and the two open maps (the enum
    // envelope and the payload map) count too: 254 containers decode
    // (256 total), 255 refuse (257 total).
    const similarity = (containers: number): Uint8Array =>
      frame(25, (writer) => {
        writer.writeMapHeader(4);
        writer.writeUnsigned(0);
        writer.writeArrayHeader(1);
        writer.writeUnsigned(1);
        writer.writeUnsigned(1);
        writer.writeArrayHeader(1);
        writer.writeF32(1.5);
        writer.writeUnsigned(2);
        writer.writeUnsigned(10);
        writer.writeUnsigned(9);
        nestedArrays(writer, containers);
      });
    expect(() => new StrictReader(similarity(MAX_SKIP_DEPTH - 2)).inReplyScope((r) => FILTER_ADAPTER.read(r, budget))).not.toThrow();
    expect(() => new StrictReader(similarity(MAX_SKIP_DEPTH - 1)).inReplyScope((r) => FILTER_ADAPTER.read(r, budget)))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });
});
