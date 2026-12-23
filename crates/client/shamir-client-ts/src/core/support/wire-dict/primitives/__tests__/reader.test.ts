/**
 * Unit tests for the strict wire reader (`reader.ts`) — ported byte for byte
 * from the Rust typed-error contract
 * (`crates/query/shamir-query-types/src/wire/codec/tests/derive/typed_error_contract.rs`,
 * `CASES`) plus the reader-focused cases of round A item 1.
 *
 * The toy enum used for every CASES row has variant 0 = UNIT variant and
 * variant 1 = payload variant (payload: a non-negative integer), exactly the
 * shape the Rust contract's `assert_cases` is valid for.
 */

import { describe, it, expect } from 'vitest';
import { WireStrictError, type WireStrictErrorKind } from '../errors.js';
import { StrictReader, readExternalEnum, type ExternalEnumVariant, type WireValue } from '../reader.js';

// ── toy enum: variant 0 unit, variant 1 payload ──────────────────────────────

function readPayload(reader: StrictReader): number {
  const value = reader.readValue();
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw new WireStrictError('decode', 'wrong payload type: expected an unsigned integer');
  }
  return value;
}

const TOY_VARIANTS: readonly ExternalEnumVariant<number>[] = [
  { id: 0, unit: true },
  { id: 1, unit: false, readPayload },
];

function bytesOf(...bytes: number[]): Uint8Array {
  return new Uint8Array(bytes);
}

// ── the 13 CASES of the Rust contract ────────────────────────────────────────

// Byte-for-byte port of `CASES` in typed_error_contract.rs; 0x63 = 99 (an id no
// variant owns), 0xa1 0x78 = fixstr "x".
const CASES: readonly (readonly [readonly number[], WireStrictErrorKind])[] = [
  [[0x81, 0x63, 0xc0], 'invalid-identifier'],
  [[0x82, 0x00, 0xc0, 0x01, 0xc0], 'multiple-entries'],
  [[0x80], 'invalid-shape'],
  [[0xc0], 'invalid-shape'],
  [[0xa1, 0x78], 'invalid-shape'],
  [[0xd0, 0x00], 'invalid-identifier'],
  [[0x81, 0xa1, 0x78, 0xc0], 'invalid-identifier'],
  [[0x81, 0x01, 0xa1, 0x78], 'decode'],
  [[0x00, 0xff], 'decode'],
  [[0x01], 'invalid-shape'],
  [[0x63], 'invalid-identifier'],
  [[0x90], 'invalid-shape'],
  [[0x81, 0xd0, 0x00, 0xc0], 'invalid-identifier'],
];

describe('readExternalEnum: the 13 Rust CASES', () => {
  for (const [bytes, kind] of CASES) {
    it(`case ${bytes.map((b) => b.toString(16).padStart(2, '0')).join(' ')} -> ${kind}`, () => {
      const reader = new StrictReader(bytesOf(...bytes));
      try {
        const value = readExternalEnum(reader, TOY_VARIANTS);
        reader.finish();
        expect.unreachable(`expected ${kind} error, got ${JSON.stringify(value)}`);
      } catch (error) {
        expect(error).toBeInstanceOf(WireStrictError);
        expect((error as WireStrictError).kind).toBe(kind);
      }
    });
  }
});

// ── multi-entry error ordering ──────────────────────────────────────────────

describe('readExternalEnum: multi-entry error ordering (Rust external_enum.rs)', () => {
  it('a valid second key yields multiple-entries after the first payload', () => {
    const reader = new StrictReader(bytesOf(0x82, 0x00, 0xc0, 0x01, 0xc0));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(
      expect.objectContaining({ kind: 'multiple-entries' }),
    );
  });

  it('a truncated second key is a decode error, not multiple-entries', () => {
    // fixmap(2), key 0, nil, then a fixstr header whose byte never arrives.
    const reader = new StrictReader(bytesOf(0x82, 0x00, 0xc0, 0xa1));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a nil second key is a valid IgnoredAny key, so multiple-entries', () => {
    // fixmap(2), key 0, nil, then nil (0xc0) as the second key — valid as a
    // generic MessagePack key (Rust `map.next_key::<IgnoredAny>()`), so the
    // map's extra entry surfaces as multiple-entries, not decode.
    const reader = new StrictReader(bytesOf(0x82, 0x00, 0xc0, 0xc0));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(
      expect.objectContaining({ kind: 'multiple-entries' }),
    );
  });

  it('a float32 second key is a valid IgnoredAny key, so multiple-entries', () => {
    // fixmap(2), key 0, nil, then float32 (0xca + 4 bytes) as the second key —
    // IgnoredAny accepts float32 even though the strict generic parser rejects it.
    const reader = new StrictReader(bytesOf(0x82, 0x00, 0xc0, 0xca, 0x3f, 0xc0, 0x00, 0x00));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(
      expect.objectContaining({ kind: 'multiple-entries' }),
    );
  });

  it('a nested array containing float32 as the second key yields multiple-entries', () => {
    // fixmap(2), key 0, nil, then fixarray(1) [ float32 ] as the second key.
    const reader = new StrictReader(bytesOf(0x82, 0x00, 0xc0, 0x91, 0xca, 0x3f, 0xc0, 0x00, 0x00));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(
      expect.objectContaining({ kind: 'multiple-entries' }),
    );
  });

  it('a truncated second key inside an array is a decode error, not multiple-entries', () => {
    // fixmap(2), key 0, nil, then fixarray(2) whose float32 element never arrives.
    const reader = new StrictReader(bytesOf(0x82, 0x00, 0xc0, 0x92, 0xca));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('the reserved 0xc1 marker as the second key is a decode error', () => {
    const reader = new StrictReader(bytesOf(0x82, 0x00, 0xc0, 0xc1));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('skipValue consumes exactly one value (the next byte is left untouched)', () => {
    // skip float32, then a bool follows.
    const reader = new StrictReader(bytesOf(0xca, 0x3f, 0xc0, 0x00, 0x00, 0xc3));
    reader.skipValue();
    expect(reader.readBool()).toBe(true);
    reader.finish();
  });
});

// ── systematic marker-family classification at the enum site ────────────────
//
// ONE table-driven pass over every MessagePack marker family, GENERATED: each
// row stores a hex string of one complete reference value, the byte length of
// its complete header (marker-inclusive: fixed integer markers plus payload
// widths; fixstr as marker only; str/bin as marker + length bytes; ext as
// marker + length + type byte; fixext as marker + type byte = 2 bytes;
// containers as marker + length bytes), the complete expected outcome, and whether a complete
// header alone already rejects the container without any children (true only
// for arrays, which are rejected at the enum site before their elements).
//
// Every strict prefix (length 0 through fullLength-1) of every row is then
// checked programmatically:
// - prefix shorter than the header → `decode` (truncated marker/length bytes);
// - a complete array header → `invalid-shape`
// - maps are legal enum grammar, so an incomplete non-empty map stays
//   `decode`;
// - complete empty-map rows are `invalid-shape`.
// Finally the full reference value itself is checked. No handwritten prefix
// rows exist anywhere in this suite, and there are no exceptions: every strict
// prefix is `decode` except when the prefix already contains a complete
// rejected array header — plus ONE documented exception recorded explicitly
// via `prefixOutcomeOverrides` (see the unknown-id fixmap row below).

type RowOutcome = 'ok' | WireStrictErrorKind;

interface ReferenceRow {
  readonly family: string;
  /** Complete reference value, hex-encoded, bytes separated by single spaces. */
  readonly hex: string;
  readonly completeExpect: RowOutcome;
  /** True when the complete container header alone already rejects (arrays). */
  readonly headerAloneRejects: boolean;
  /**
   * Explicit prefix-length → outcome override. Documented exception only:
   * the unknown-ID fixmap `81 63 c0` — its strict prefix of length 2
   * (`81 63`) is a complete fixmap header plus a complete unknown
   * identifier, and `readExternalEnum` rejects the unknown id BEFORE
   * consuming its value, so that prefix is already `invalid-identifier`
   * even though the payload byte (`c0`) is missing.
   */
  readonly prefixOutcomeOverrides?: Readonly<Record<number, RowOutcome>>;
}

const REFERENCE_ROWS: readonly ReferenceRow[] = [
  // positive one-byte fixint
  { family: 'positive fixint 0', hex: '00', completeExpect: 'ok', headerAloneRejects: false },
  { family: 'positive fixint 5', hex: '05', completeExpect: 'invalid-identifier', headerAloneRejects: false },
  { family: 'negative fixint', hex: 'ff', completeExpect: 'invalid-identifier', headerAloneRejects: false },
  // nil, bools, reserved
  { family: 'nil', hex: 'c0', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'bool false', hex: 'c2', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'bool true', hex: 'c3', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'reserved 0xc1', hex: 'c1', completeExpect: 'decode', headerAloneRejects: false },
  // unsigned identifiers of variant 0 (legal bare unit ids)
  { family: 'uint8', hex: 'cc 00', completeExpect: 'ok', headerAloneRejects: false },
  { family: 'uint16', hex: 'cd 00 00', completeExpect: 'ok', headerAloneRejects: false },
  { family: 'uint32', hex: 'ce 00 00 00 00', completeExpect: 'ok', headerAloneRejects: false },
  { family: 'uint64', hex: 'cf 00 00 00 00 00 00 00 00', completeExpect: 'ok', headerAloneRejects: false },
  // signed integers
  { family: 'int8', hex: 'd0 00', completeExpect: 'invalid-identifier', headerAloneRejects: false },
  { family: 'int16', hex: 'd1 00 00', completeExpect: 'invalid-identifier', headerAloneRejects: false },
  { family: 'int32', hex: 'd2 00 00 00 00', completeExpect: 'invalid-identifier', headerAloneRejects: false },
  { family: 'int64', hex: 'd3 00 00 00 00 00 00 00 00', completeExpect: 'invalid-identifier', headerAloneRejects: false },
  // floats (the lone 0xcb byte is already a truncated prefix of its row)
  { family: 'float32', hex: 'ca 3f c0 00 00', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'float64', hex: 'cb 3f f0 00 00 00 00 00 00', completeExpect: 'invalid-shape', headerAloneRejects: false },
  // strings
  { family: 'fixstr', hex: 'a1 61', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'str8', hex: 'd9 01 61', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'str16', hex: 'da 00 01 61', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'str32', hex: 'db 00 00 00 01 61', completeExpect: 'invalid-shape', headerAloneRejects: false },
  // bins
  { family: 'bin8', hex: 'c4 01 2a', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'bin16', hex: 'c5 00 01 2a', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'bin32', hex: 'c6 00 00 00 01 2a', completeExpect: 'invalid-shape', headerAloneRejects: false },
  // fixext1/2/4/8/16 — ext type 5, 0xaa payload; header = marker + type byte
  { family: 'fixext1', hex: 'd4 05 aa', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'fixext2', hex: 'd5 05 aa aa', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'fixext4', hex: 'd6 05 aa aa aa aa', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'fixext8', hex: 'd7 05 aa aa aa aa aa aa aa aa', completeExpect: 'invalid-shape', headerAloneRejects: false },
  {
    family: 'fixext16',
    hex: 'd8 05 aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa aa',
    completeExpect: 'invalid-shape',
    headerAloneRejects: false,
  },
  // ext8/16/32 — length 1, ext type 5; header = marker + length + type byte
  { family: 'ext8', hex: 'c7 01 05 aa', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'ext16', hex: 'c8 00 01 05 aa', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'ext32', hex: 'c9 00 00 00 01 05 aa', completeExpect: 'invalid-shape', headerAloneRejects: false },
  // arrays — the complete header alone rejects, no element is ever read
  { family: 'fixarray empty', hex: '90', completeExpect: 'invalid-shape', headerAloneRejects: true },
  { family: 'fixarray(1)', hex: '91 00', completeExpect: 'invalid-shape', headerAloneRejects: true },
  { family: 'array16', hex: 'dc 00 01 00', completeExpect: 'invalid-shape', headerAloneRejects: true },
  { family: 'array32', hex: 'dd 00 00 00 01 00', completeExpect: 'invalid-shape', headerAloneRejects: true },
  // maps — parsed through the enum grammar itself
  { family: 'fixmap empty', hex: '80', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'map16 empty', hex: 'de 00 00', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'map32 empty', hex: 'df 00 00 00 00', completeExpect: 'invalid-shape', headerAloneRejects: false },
  { family: 'fixmap {0: nil} unit', hex: '81 00 c0', completeExpect: 'ok', headerAloneRejects: false },
  { family: 'map16 {0: nil} unit', hex: 'de 00 01 00 c0', completeExpect: 'ok', headerAloneRejects: false },
  { family: 'map32 {0: nil} unit', hex: 'df 00 00 00 01 00 c0', completeExpect: 'ok', headerAloneRejects: false },
  // The Rust CASES[0] row: fixmap(1) {99: nil} with an id (0x63 = 99) no
  // variant owns. The complete value is invalid-identifier, and so is the
  // strict prefix `81 63` (length 2): readExternalEnum reads the map header,
  // then the identifier, and rejects the unknown id BEFORE reading its value,
  // so the missing payload byte never turns that prefix into `decode`. This
  // prefixOutcomeOverrides entry is the ONLY handwritten prefix expectation
  // in the generated pass; every other strict prefix of every row is still
  // classified by expandRow (decode, or invalid-shape for complete arrays).
  {
    family: 'fixmap {99: nil} unknown id',
    hex: '81 63 c0',
    completeExpect: 'invalid-identifier',
    headerAloneRejects: false,
    prefixOutcomeOverrides: { 2: 'invalid-identifier' },
  },
];

/**
 * Marker-inclusive header length in bytes, derived from the row's first marker
 * byte: array and map containers only (fixarray 0x90..0x9f and fixmap
 * 0x80..0x8f are marker-only; array16/32 and map16/32 carry 2 or 4 length
 * bytes). The two fix bands (0x80..0x8f maps, 0x90..0x9f arrays) are disjoint.
 * Every other family has no header-only case and yields `null`.
 */
function containerHeaderLength(firstByte: number): number | null {
  if (firstByte >= 0x90 && firstByte <= 0x9f) return 1;
  if (firstByte === 0xdc) return 3;
  if (firstByte === 0xdd) return 5;
  if (firstByte >= 0x80 && firstByte <= 0x8f) return 1;
  if (firstByte === 0xde) return 3;
  if (firstByte === 0xdf) return 5;
  return null;
}

/** Parse a hex string (space-separated bytes) into a fresh `Uint8Array`. */
function bytesOfHex(hex: string): Uint8Array {
  const tokens = hex.split(' ');
  const out = new Uint8Array(tokens.length);
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i];
    if (token === undefined || !/^[0-9a-f]{2}$/.test(token)) {
      throw new Error(`malformed hex fixture token "${String(token)}" in "${hex}"`);
    }
    out[i] = Number.parseInt(token, 16);
  }
  return out;
}

interface GeneratedCase {
  readonly label: string;
  readonly bytes: Uint8Array;
  readonly expect: RowOutcome;
}

/**
 * Expand one reference row into (a) every strict prefix of length
 * 0..fullLength-1 with its classified expectation and (b) the complete value.
 */
function expandRow(row: ReferenceRow): readonly GeneratedCase[] {
  const full = bytesOfHex(row.hex);
  if (full.length === 0 || full[0] === undefined) {
    throw new WireStrictError('decode', `reference row "${row.family}" has an empty byte list`);
  }
  const headerLength = containerHeaderLength(full[0]);
  const cases: GeneratedCase[] = [];
  for (let prefixLength = 0; prefixLength < full.length; prefixLength += 1) {
    let expected: RowOutcome;
    const override = row.prefixOutcomeOverrides?.[prefixLength];
    if (override !== undefined) {
      expected = override;
    } else if (headerLength === null) {
      // Non-container family: no header-only case exists, every strict prefix
      // is a truncated decode error.
      expected = 'decode';
    } else if (prefixLength < headerLength) {
      expected = 'decode';
    } else if (row.headerAloneRejects) {
      // A rejected array with a complete header: invalid-shape even with no
      // element bytes present.
      expected = 'invalid-shape';
    } else {
      // Legal-shape container (map) with children still missing: decode.
      expected = 'decode';
    }
    const prefix = full.slice(0, prefixLength);
    const hexLabel = Array.from(prefix)
      .map((byte) => byte.toString(16).padStart(2, '0'))
      .join(' ');
    cases.push({ label: `${row.family} | prefix[${prefixLength}/${full.length}] ${hexLabel} -> ${expected}`, bytes: prefix, expect: expected });
  }
  cases.push({
    label: `${row.family} | complete ${row.hex} -> ${row.completeExpect}`,
    bytes: full,
    expect: row.completeExpect,
  });
  return cases;
}

const GENERATED_ROWS: readonly (readonly GeneratedCase[])[] = REFERENCE_ROWS.map(expandRow);

describe('readExternalEnum: every marker family at the enum site (all strict prefixes vs complete)', () => {
  it.each(GENERATED_ROWS.map((rowCases) => [rowCases] as const))('%#', (rowCases) => {
    for (const { label, bytes, expect: expected } of rowCases) {
      if (expected === 'ok') {
        const reader = new StrictReader(bytes);
        expect(readExternalEnum(reader, TOY_VARIANTS), label).toEqual({ id: 0, value: undefined });
        expect(() => reader.finish(), label).not.toThrow();
      } else {
        const reader = new StrictReader(bytes);
        expect(() => readExternalEnum(reader, TOY_VARIANTS), label).toThrowError(
          expect.objectContaining({ kind: expected }),
        );
      }
    }
  });
});

// ── accepted enum forms ──────────────────────────────────────────────────────

describe('readExternalEnum: accepted forms', () => {
  it('bare unit id is accepted', () => {
    const reader = new StrictReader(bytesOf(0x00));
    expect(readExternalEnum(reader, TOY_VARIANTS)).toEqual({ id: 0, value: undefined });
    reader.finish();
  });

  it('unit variant as {id: nil} is accepted', () => {
    const reader = new StrictReader(bytesOf(0x81, 0x00, 0xc0));
    expect(readExternalEnum(reader, TOY_VARIANTS)).toEqual({ id: 0, value: undefined });
    reader.finish();
  });

  it('payload variant as {id: payload} is accepted', () => {
    const reader = new StrictReader(bytesOf(0x81, 0x01, 0x05));
    expect(readExternalEnum(reader, TOY_VARIANTS)).toEqual({ id: 1, value: 5 });
    reader.finish();
  });
});

describe('readExternalEnum: trailing and truncation', () => {
  it('trailing bytes after a valid enum value are a decode error on finish()', () => {
    const reader = new StrictReader(bytesOf(0x81, 0x00, 0xc0, 0xff));
    readExternalEnum(reader, TOY_VARIANTS);
    expect(() => reader.finish()).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a truncated uint16 identifier is a decode error, not a RangeError', () => {
    const reader = new StrictReader(bytesOf(0xcd, 0x01));
    expect(() => reader.readIdentifier()).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it.each([
    [[0xd0], 'int8'],
    [[0xd1, 0x00], 'int16'],
    [[0xd2, 0x00, 0x00], 'int32'],
    [[0xd3, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], 'int64'],
  ] as readonly (readonly [readonly number[], string])[])(
    'a truncated signed identifier (%s) is a decode error, not invalid-identifier',
    (bytes) => {
      const reader = new StrictReader(bytesOf(...bytes));
      expect(() => reader.readIdentifier()).toThrowError(expect.objectContaining({ kind: 'decode' }));
    },
  );

  it('a truncated signed identifier at the enum site is a decode error', () => {
    // bare int8 whose payload byte never arrives — readExternalEnum must parse
    // the signed value before raising, so this stays decode.
    const reader = new StrictReader(bytesOf(0xd0));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a complete signed identifier at the enum site is still invalid-identifier', () => {
    const reader = new StrictReader(bytesOf(0xd0, 0x00));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(
      expect.objectContaining({ kind: 'invalid-identifier' }),
    );
  });

  it('a truncated string at the enum site is a decode error, not invalid-shape', () => {
    // fixstr(5) with only one payload byte — the parser must attempt the
    // string read first, so the truncation surfaces as `decode`.
    const reader = new StrictReader(bytesOf(0xa5, 0x61));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a complete string at the enum site is still invalid-shape', () => {
    const reader = new StrictReader(bytesOf(0xa1, 0x78));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
  });

  it('a truncated bin at the enum site is a decode error, not invalid-shape', () => {
    // bin8 claiming 2 bytes but delivering only 1.
    const reader = new StrictReader(bytesOf(0xc4, 0x02, 0x01));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('a complete bin at the enum site is still invalid-shape', () => {
    const reader = new StrictReader(bytesOf(0xc4, 0x01, 0x00));
    expect(() => readExternalEnum(reader, TOY_VARIANTS)).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
  });

  it('a truncated buffer inside a string is a decode error', () => {
    const reader = new StrictReader(bytesOf(0xa5, 0x61));
    expect(() => reader.readStr()).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });
});

// ── enum-site payload variant reading a struct header ─────────────────────────

describe('readExternalEnum: payload variant with a struct-header payload', () => {
  /** Payload variant whose reader consumes a struct (map) at the payload site. */
  function readStructPayload(reader: StrictReader): number {
    const count = reader.readStructHeader();
    for (let i = 0; i < count; i += 1) {
      reader.readIdentifier();
      reader.readValue();
    }
    return count;
  }

  const STRUCT_VARIANTS: readonly ExternalEnumVariant<number>[] = [
    { id: 0, unit: true },
    { id: 1, unit: false, readPayload: readStructPayload },
  ];

  it('a positional array at an enum payload struct site is positional-struct', () => {
    // {1: [0]} — fixmap(1), id 1, fixarray(1) containing 0.
    const reader = new StrictReader(bytesOf(0x81, 0x01, 0x91, 0x00));
    expect(() => readExternalEnum(reader, STRUCT_VARIANTS)).toThrowError(
      expect.objectContaining({ kind: 'positional-struct' }),
    );
  });

  it('a map payload at an enum payload struct site is accepted', () => {
    // {1: {0: nil}} — fixmap(1), id 1, fixmap(1) {0: nil}.
    const reader = new StrictReader(bytesOf(0x81, 0x01, 0x81, 0x00, 0xc0));
    expect(readExternalEnum(reader, STRUCT_VARIANTS)).toEqual({ id: 1, value: 1 });
    reader.finish();
  });
});

// ── unsigned identifiers ─────────────────────────────────────────────────────

describe('readIdentifier widths', () => {
  it.each([
    [[0x00], 0],
    [[0x7f], 127],
    [[0xcc, 0x80], 128],
    [[0xcd, 0xff, 0xff], 65535],
    [[0xce, 0xff, 0xff, 0xff, 0xff], 4294967295],
  ] as readonly (readonly [readonly number[], number])[])('%j -> %p', (bytes, expected) => {
    const reader = new StrictReader(bytesOf(...bytes));
    expect(reader.readIdentifier()).toBe(expected);
    reader.finish();
  });

  it('uint64 above Number.MAX_SAFE_INTEGER is returned as bigint', () => {
    // 0xcf + 80 00 00 00 00 00 00 00 = 2^63
    const reader = new StrictReader(bytesOf(0xcf, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00));
    expect(reader.readIdentifier()).toBe(2n ** 63n);
    reader.finish();
  });

  it('uint64 within the safe range is returned as number', () => {
    const reader = new StrictReader(bytesOf(0xcf, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2a));
    expect(reader.readIdentifier()).toBe(42);
    reader.finish();
  });

  it.each([
    [[0xff], 'negative fixint'],
    [[0xe0], 'negative fixint'],
    [[0xd0, 0x00], 'int8'],
    [[0xd3, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff], 'int64'],
    [[0xa1, 0x78], 'str'],
    [[0xc4, 0x01, 0x00], 'bin'],
    [[0xc2], 'bool'],
    [[0xcb, 0x3f, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], 'float64'],
  ] as readonly (readonly [readonly number[], string])[])('rejects %s as invalid-identifier', (bytes) => {
    const reader = new StrictReader(bytesOf(...bytes));
    expect(() => reader.readIdentifier()).toThrowError(expect.objectContaining({ kind: 'invalid-identifier' }));
  });
});

// ── headers and struct sites ─────────────────────────────────────────────────

describe('headers and struct-site behaviour', () => {
  it.each([
    [[0x80], 0],
    [[0x8f], 15],
    [[0xde, 0x01, 0x00], 256],
    [[0xdf, 0x00, 0x01, 0x00, 0x00], 65536],
  ] as readonly (readonly [readonly number[], number])[])('map header %j -> %p', (bytes, expected) => {
    const reader = new StrictReader(bytesOf(...bytes));
    expect(reader.readMapHeader()).toBe(expected);
    reader.finish();
  });

  it.each([
    [[0x90], 0],
    [[0x9f], 15],
    [[0xdc, 0x01, 0x00], 256],
    [[0xdd, 0x00, 0x01, 0x00, 0x00], 65536],
  ] as readonly (readonly [readonly number[], number])[])('array header %j -> %p', (bytes, expected) => {
    const reader = new StrictReader(bytesOf(...bytes));
    expect(reader.readArrayHeader()).toBe(expected);
    reader.finish();
  });

  it('a map at a struct site yields its entry count, with the payload fully consumed', () => {
    const reader = new StrictReader(bytesOf(0x82, 0x00, 0xc0, 0x01, 0xc0));
    expect(reader.readStructHeader()).toBe(2);
    // {0: nil, 1: nil} — consume both entries logically before finish().
    expect(reader.readIdentifier()).toBe(0);
    reader.readNil();
    expect(reader.readIdentifier()).toBe(1);
    reader.readNil();
    reader.finish();
  });

  it('a positional array at a struct site is positional-struct', () => {
    const reader = new StrictReader(bytesOf(0x91, 0x00));
    expect(() => reader.readStructHeader()).toThrowError(expect.objectContaining({ kind: 'positional-struct' }));
  });

  it('anything else at a struct site is invalid-shape', () => {
    const reader = new StrictReader(bytesOf(0xc2));
    expect(() => reader.readStructHeader()).toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
  });
});

// ── scalars ──────────────────────────────────────────────────────────────────

describe('scalar reads', () => {
  it('reads fixstr and str8 as UTF-8', () => {
    expect(new StrictReader(bytesOf(0xa2, 0x61, 0x62)).readStr()).toBe('ab');
    const reader = new StrictReader(bytesOf(0xd9, 0x02, 0x61, 0x62));
    expect(reader.readStr()).toBe('ab');
    reader.finish();
  });

  it('invalid UTF-8 is a decode error (fatal decoder)', () => {
    const reader = new StrictReader(bytesOf(0xa1, 0xff));
    expect(() => reader.readStr()).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('reads bin8 as Uint8Array', () => {
    const reader = new StrictReader(bytesOf(0xc4, 0x02, 0x01, 0x02));
    const data = reader.readBin();
    expect(data).toBeInstanceOf(Uint8Array);
    expect(Array.from(data)).toEqual([1, 2]);
    reader.finish();
  });

  it('reads bool and nil', () => {
    const reader = new StrictReader(bytesOf(0xc3, 0xc2, 0xc0));
    expect(reader.readBool()).toBe(true);
    expect(reader.readBool()).toBe(false);
    expect(reader.readNil()).toBeUndefined();
    reader.finish();
  });

  it('readNil rejects a non-nil marker with a decode error', () => {
    const reader = new StrictReader(bytesOf(0xc2));
    expect(() => reader.readNil()).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('reads u64 as bigint from a small fixint', () => {
    const reader = new StrictReader(bytesOf(0x05));
    expect(reader.readU64()).toBe(5n);
    reader.finish();
  });

  it('reads f64 (marker 0xcb + eight bytes) and rejects float32', () => {
    const reader = new StrictReader(bytesOf(0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00));
    expect(reader.readF64()).toBe(1.5);
    reader.finish();
    const f32 = new StrictReader(bytesOf(0xca, 0x3f, 0xc0, 0x00, 0x00));
    expect(() => f32.readF64()).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });
});

// ── ext ──────────────────────────────────────────────────────────────────────

describe('readExt', () => {
  it('reads a fixext1 with an expected type', () => {
    const reader = new StrictReader(bytesOf(0xd4, 0x05, 0xaa));
    const ext = reader.readExt(new Set([5]));
    expect(ext.extType).toBe(5);
    expect(Array.from(ext.data)).toEqual([0xaa]);
    reader.finish();
  });

  it('reads an ext8 payload of arbitrary length', () => {
    const reader = new StrictReader(bytesOf(0xc7, 0x03, 0x07, 0x01, 0x02, 0x03));
    const ext = reader.readExt(new Set([7]));
    expect(ext.extType).toBe(7);
    expect(Array.from(ext.data)).toEqual([1, 2, 3]);
    reader.finish();
  });

  it('rejects an unexpected ext type as invalid-shape', () => {
    const reader = new StrictReader(bytesOf(0xd4, 0x05, 0xaa));
    expect(() => reader.readExt(new Set([6]))).toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
  });

  it('reports decode, not invalid-shape, for an unexpected ext type with a truncated payload', () => {
    const reader = new StrictReader(bytesOf(0xd4, 0x05));
    expect(() => reader.readExt(new Set([9]))).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('rejects a non-ext value as invalid-shape', () => {
    const reader = new StrictReader(bytesOf(0xc2));
    expect(() => reader.readExt(new Set([5]))).toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
  });
});

// ── generic values: integer keys survive, duplicates preserved ──────────────

function readOne(bytes: number[]): WireValue {
  const reader = new StrictReader(bytesOf(...bytes));
  const value = reader.readValue();
  reader.finish();
  return value;
}

describe('generic value parsing', () => {
  it('an integer map key survives as a number', () => {
    // {0: "a"} = fixmap(1) 0x81, key 0x00, fixstr "a"
    const value = readOne([0x81, 0x00, 0xa1, 0x61]);
    expect(value).toEqual({ entries: [{ key: 0, value: 'a' }] });
  });

  it('a string map key stays a string, so {"0": "a"} differs from {0: "a"}', () => {
    // {"0": "a"} = fixmap(1) 0x81, fixstr "0" 0xa1 0x30, fixstr "a"
    const value = readOne([0x81, 0xa1, 0x30, 0xa1, 0x61]);
    expect(value).toEqual({ entries: [{ key: '0', value: 'a' }] });
  });

  it('duplicate keys are kept in wire order, never collapsed', () => {
    // {0: "a", 0: "b"} = 0x82, 0x00, 0xa1 0x61, 0x00, 0xa1 0x62
    const value = readOne([0x82, 0x00, 0xa1, 0x61, 0x00, 0xa1, 0x62]);
    expect(value).toEqual({
      entries: [
        { key: 0, value: 'a' },
        { key: 0, value: 'b' },
      ],
    });
  });

  it('a wide integer key survives as bigint', () => {
    // {2^63: nil} = fixmap(1), uint64 key, nil
    const value = readOne([0x81, 0xcf, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0]);
    expect(value).toEqual({ entries: [{ key: 2n ** 63n, value: null }] });
  });

  it('parses nested arrays, bools, bins and negative integers', () => {
    // [-1, true, bin(1)] = fixarray(3) 0x93, 0xff, 0xc3, 0xc4 0x01 0x07
    const value = readOne([0x93, 0xff, 0xc3, 0xc4, 0x01, 0x07]);
    expect(value).toEqual([-1, true, new Uint8Array([7])]);
  });
});

// ── float marker preservation in the generic value tree ─────────────────────

describe('generic value parsing: float marker preservation', () => {
  it('readValue boxes float32 as WireF32 instead of rejecting it', () => {
    // f32 1.5 = 0x3fc00000
    const value = readOne([0xca, 0x3f, 0xc0, 0x00, 0x00]);
    expect(value).toEqual({ f32: Math.fround(1.5) });
  });

  it('readValue boxes float64 as WireF64, so a whole number keeps its marker', () => {
    // f64 1.0 = 0x3ff0000000000000 — without boxing this would collapse to 1.
    const value = readOne([0xcb, 0x3f, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    expect(value).toEqual({ f64: 1 });
  });

  it('a plain integer stays an unboxed number next to boxed floats', () => {
    // [7, f32 1.5, f64 1.0]
    const value = readOne([0x93, 0x07, 0xca, 0x3f, 0xc0, 0x00, 0x00, 0xcb, 0x3f, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    expect(value).toEqual([7, { f32: Math.fround(1.5) }, { f64: 1 }]);
  });

  it('readF64 still rejects the float32 marker at a typed position', () => {
    const reader = new StrictReader(bytesOf(0xca, 0x3f, 0xc0, 0x00, 0x00));
    expect(() => reader.readF64()).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });
});

// ── readI64 (round C2): typed signed read accepting every integer marker ────

describe('readI64', () => {
  it('reads a negative fixint', () => {
    expect(new StrictReader(bytesOf(0xee)).readI64()).toBe(-18n);
  });

  it('reads int8, int16, int32 and int64 forms', () => {
    expect(new StrictReader(bytesOf(0xd0, 0x80)).readI64()).toBe(-128n);
    expect(new StrictReader(bytesOf(0xd1, 0x80, 0x00)).readI64()).toBe(-32768n);
    expect(new StrictReader(bytesOf(0xd2, 0x80, 0x00, 0x00, 0x00)).readI64()).toBe(-2147483648n);
    expect(
      new StrictReader(bytesOf(0xd3, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00)).readI64(),
    ).toBe(BigInt('-9223372036854775808'));
  });

  it('accepts unsigned markers as non-negative values, like the i64 visitor', () => {
    expect(new StrictReader(bytesOf(0x05)).readI64()).toBe(5n);
    expect(new StrictReader(bytesOf(0xcc, 0xff)).readI64()).toBe(255n);
  });

  it('rejects a non-integer marker as decode', () => {
    expect(() => new StrictReader(bytesOf(0xa1, 0x78)).readI64()).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
  });
});
