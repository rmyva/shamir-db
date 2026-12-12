import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { UnsupportedRootVariantError, WireStrictError, type WireStrictErrorKind } from '../../primitives/errors.js';
import {
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_ENUMS,
  DB_REQUEST_PAYLOAD_FIELDS,
  DB_RESPONSE_IDS,
  DB_RESPONSE_PAYLOAD_FIELDS,
} from '../../ids/generated/ids.gen.js';
import { decodeDbRequest, encodeDbRequest } from '../request.js';
import { decodeDbResponse, encodeDbResponse } from '../response.js';
import { WireWriter } from '../../primitives/writer.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
  readonly variant?: string;
  readonly nilForm?: boolean;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

interface RootVariantEntry {
  readonly id: number;
  readonly unit: boolean;
  readonly rust: string;
}

const REQUEST_TABLE = DB_REQUEST_IDS as unknown as Readonly<Record<string, RootVariantEntry>>;
const RESPONSE_TABLE = DB_RESPONSE_IDS as unknown as Readonly<Record<string, RootVariantEntry>>;

const SLICE_PAYLOAD_VARIANTS: Readonly<Record<string, ReadonlySet<string>>> = {
  // Round C4d: the seeded NEWTYPE-over-slice-enum variants ride
  // `DB_REQUEST_PAYLOAD_ENUMS` and count as supported payload variants.
  DbRequest: new Set<string>([...Object.keys(DB_REQUEST_PAYLOAD_FIELDS), ...Object.keys(DB_REQUEST_PAYLOAD_ENUMS)]),
  DbResponse: new Set<string>(Object.keys(DB_RESPONSE_PAYLOAD_FIELDS)),
};

function inSlice(type: string, variant: string | undefined): boolean {
  if (variant === undefined) {
    return false;
  }
  const table = type === 'DbRequest' ? REQUEST_TABLE : RESPONSE_TABLE;
  const entry = table[variant];
  if (entry === undefined) {
    return false;
  }
  return entry.unit || SLICE_PAYLOAD_VARIANTS[type].has(variant);
}

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed vector hex "${hex}"`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

function vectorByName(name: string): VectorRecord {
  const found = rootAccepts.find((vector) => vector.name === name);
  if (found === undefined) {
    throw new Error(`missing root accept vector "${name}"`);
  }
  return found;
}

function decodeOf(type: string): (bytes: Uint8Array) => Record<string, unknown> {
  return type === 'DbRequest' ? (bytes) => decodeDbRequest(bytes) : (bytes) => decodeDbResponse(bytes);
}

function encodeOf(type: string): (value: object) => Uint8Array {
  return type === 'DbRequest' ? (value) => encodeDbRequest(value as { op: string }) : (value) => encodeDbResponse(value as { kind: string });
}

const rootVectors = vectors.filter((vector) => vector.family === 'root');
const rootAccepts = rootVectors.filter((vector) => vector.kind === 'accept');
const rootRejects = rootVectors.filter((vector) => vector.kind === 'reject');

const UNIT_COUNTS: Readonly<Record<string, number>> = {
  DbRequest: Object.values(REQUEST_TABLE).filter((entry) => entry.unit).length,
  DbResponse: Object.values(RESPONSE_TABLE).filter((entry) => entry.unit).length,
};

describe('root codec slice: accept vectors', () => {
  it('every root accept vector inside the slice round-trips byte for byte', () => {
    const failures: string[] = [];
    let tested = 0;
    for (const vector of rootAccepts) {
      if (!inSlice(vector.type, vector.variant)) {
        continue;
      }
      tested += 1;
      const bytes = bytesOfHex(vector.hex);
      const decoded = decodeOf(vector.type)(bytes);
      const expectedTag = vector.variant as string;
      const tag = vector.type === 'DbRequest' ? 'op' : 'kind';
      if (decoded[tag] !== expectedTag) {
        failures.push(`${vector.name}: decoded tag ${String(decoded[tag])} != ${expectedTag}`);
        continue;
      }
      if (vector.nilForm === true) {
        continue;
      }
      const reEncoded = encodeOf(vector.type)(decoded);
      if (hexOf(reEncoded) !== vector.hex) {
        failures.push(`${vector.name}: re-encoded ${hexOf(reEncoded)} != ${vector.hex}`);
      }
    }
    expect(failures).toEqual([]);
    // 49 root accepts (base): the 43 of round C3 (including the tx_begin
    // omitted-isolation canonical frame of task #242 continuation 2) plus the
    // four round C4a frames (wait_for_visibility, tx_commit with None,
    // tx_commit with Some, visibility_observed) and the two round C4c-2
    // adapter-riding frames (get_record, tx_committed) and the round C4d
    // `repl` frame over the `ReplRequest` ext enum; only execute is outside
    // the slice. Round C4f adds 5 DbResponse root accepts
    // (activity_page ×2, ddl_op_status ×2, status): 49 + 5 C4f = 54. The
    // C4k remainder adds the three cursor roots (create_cursor,
    // cursor_page, record — each pinned by `cursor_roots_tests.rs`):
    // 54 + 3 = 57.
    expect(tested).toBe(57);
  });

  it('the nil form decodes like the bare form and encodes to the BARE bytes', () => {
    const bare = vectorByName('dbrequest-ping');
    const nilForm = vectorByName('dbrequest-ping-nil-form');
    const bareBytes = bytesOfHex(bare.hex);
    const decodedBare = decodeDbRequest(bareBytes);
    const decodedNil = decodeDbRequest(bytesOfHex(nilForm.hex));
    expect(decodedNil).toEqual(decodedBare);
    expect(encodeDbRequest(decodedNil)).toEqual(bareBytes);
  });

  it('decodes each in-slice UNIT accept vector to the EXACT named-form value', () => {
    const failures: string[] = [];
    let tested = 0;
    for (const vector of rootAccepts) {
      if (!inSlice(vector.type, vector.variant) || vector.nilForm === true) {
        continue;
      }
      const table = vector.type === 'DbRequest' ? REQUEST_TABLE : RESPONSE_TABLE;
      if (!table[vector.variant as string]?.unit) {
        // Payload vectors are asserted to their exact named form in
        // root-terminal.test.ts against the generated field tables.
        continue;
      }
      tested += 1;
      const expected: Record<string, unknown> =
        vector.type === 'DbRequest' ? { op: vector.variant } : { kind: vector.variant };
      const decoded = decodeOf(vector.type)(bytesOfHex(vector.hex));
      if (JSON.stringify(decoded) !== JSON.stringify(expected)) {
        failures.push(`${vector.name}: decoded ${JSON.stringify(decoded)} != ${JSON.stringify(expected)}`);
      }
    }
    expect(failures).toEqual([]);
    expect(tested).toBe(6);
  });

  it('encoding an unsupported known payload variant throws UnsupportedRootVariant', () => {
    // Round C4l: `batch`/`tx_batch`/`repl` gained payload readers, so
    // DbResponse has no unsupported payload variant; `execute` (the shared
    // vector `dbrequest-execute-frame-a` reject oracle) stays the only case.
    const cases: readonly {
      encode: (value: object) => Uint8Array;
      root: 'DbRequest' | 'DbResponse';
      variant: string;
    }[] = [
      { encode: (value) => encodeDbRequest(value as { op: string }), root: 'DbRequest', variant: 'execute' },
    ];
    for (const testCase of cases) {
      try {
        testCase.encode({ [testCase.root === 'DbRequest' ? 'op' : 'kind']: testCase.variant });
        expect.unreachable('encode must reject the unsupported variant');
      } catch (err) {
        expect(err).toBeInstanceOf(UnsupportedRootVariantError);
        expect((err as UnsupportedRootVariantError).root).toBe(testCase.root);
        expect((err as UnsupportedRootVariantError).variant).toBe(testCase.variant);
      }
    }
  });

  it('exactly ONE accept vector lies outside the slice and is rejected as UnsupportedRootVariant', () => {
    const outside = rootAccepts.filter((vector) => !inSlice(vector.type, vector.variant));
    expect(outside.map((vector) => vector.name)).toEqual(['dbrequest-execute-frame-a']);
    const bytes = bytesOfHex(outside[0]?.hex as string);
    try {
      decodeDbRequest(bytes);
      expect.unreachable('decode must reject the execute frame');
    } catch (err) {
      expect(err).toBeInstanceOf(UnsupportedRootVariantError);
      expect((err as UnsupportedRootVariantError).root).toBe('DbRequest');
      expect((err as UnsupportedRootVariantError).variant).toBe('execute');
    }
  });

  it('an unsupported map variant with a second root entry is multiple-entries, not UnsupportedRootVariant', () => {
    const writer = new WireWriter();
    writer.writeMapHeader(2);
    writer.writeUnsigned((REQUEST_TABLE.execute as RootVariantEntry).id);
    writer.writeMapHeader(0);
    writer.writeUnsigned((REQUEST_TABLE.ping as RootVariantEntry).id);
    writer.writeNil();
    try {
      decodeDbRequest(writer.finish());
      expect.unreachable('decode must reject the multi-entry root map');
    } catch (err) {
      expect(err).toBeInstanceOf(WireStrictError);
      expect((err as WireStrictError).kind).toBe('multiple-entries');
    }
  });

  it('a positional array payload at an unsupported struct site is positional-struct, not decode', () => {
    const writer = new WireWriter();
    writer.writeMapHeader(1);
    writer.writeUnsigned((REQUEST_TABLE.execute as RootVariantEntry).id);
    writer.writeArrayHeader(0);
    try {
      decodeDbRequest(writer.finish());
      expect.unreachable('decode must reject the positional array payload');
    } catch (err) {
      expect(err).toBeInstanceOf(WireStrictError);
      expect((err as WireStrictError).kind).toBe('positional-struct');
    }
  });

  it('trailing bytes after a well-formed unsupported root frame throw WireStrictError with kind decode', () => {
    const writer = new WireWriter();
    writer.writeMapHeader(1);
    writer.writeUnsigned((REQUEST_TABLE.execute as RootVariantEntry).id);
    writer.writeMapHeader(0);
    const frame = writer.finish();
    const bytes = new Uint8Array(frame.length + 1);
    bytes.set(frame, 0);
    bytes[frame.length] = (REQUEST_TABLE.ping as RootVariantEntry).id;
    try {
      decodeDbRequest(bytes);
      expect.unreachable('decode must reject the trailing byte');
    } catch (err) {
      expect(err).toBeInstanceOf(WireStrictError);
      expect((err as WireStrictError).kind).toBe('decode');
    }
  });
});

describe('root codec slice: reject vectors', () => {
  it('every root reject vector (both types) throws the named error class', () => {
    const failures: string[] = [];
    for (const vector of rootRejects) {
      const bytes = bytesOfHex(vector.hex);
      try {
        decodeOf(vector.type)(bytes);
        failures.push(`${vector.name}: decoder accepted reject vector`);
        continue;
      } catch (err) {
        if (!(err instanceof WireStrictError)) {
          failures.push(`${vector.name}: threw ${(err as Error).constructor.name}, not WireStrictError`);
          continue;
        }
        if (err.kind !== (vector.error as WireStrictErrorKind)) {
          failures.push(`${vector.name}: kind ${err.kind} != ${vector.error}`);
        }
      }
    }
    expect(failures).toEqual([]);
    // Later rounds may append additional root reject vectors.
    expect(rootRejects.length).toBeGreaterThanOrEqual(30);
  });
});

describe('root codec slice: exhaustive unit variants', () => {
  it('every unit variant encodes the bare table id and decodes back, per root', () => {
    for (const [type, table] of Object.entries({ DbRequest: REQUEST_TABLE, DbResponse: RESPONSE_TABLE })) {
      const units = Object.entries(table).filter(([, entry]) => entry.unit);
      expect(units.length).toBe(type === 'DbRequest' ? 2 : 4);
      for (const [wire, entry] of units) {
        const bytes = encodeOf(type)({ [type === 'DbRequest' ? 'op' : 'kind']: wire });
        expect(hexOf(bytes)).toBe(hexOf(new Uint8Array([entry.id])));
        const decoded = decodeOf(type)(bytes);
        const tag = type === 'DbRequest' ? 'op' : 'kind';
        expect(decoded[tag]).toBe(wire);
      }
    }
  });

  it('the unit variant counts match the generated tables', () => {
    expect(UNIT_COUNTS.DbRequest).toBe(2);
    expect(UNIT_COUNTS.DbResponse).toBe(4);
  });
});

describe('root codec slice: unknown map identifier', () => {
  it('a map frame with an id no variant owns is invalid-identifier, per root', () => {
    for (const [type, table] of Object.entries({ DbRequest: REQUEST_TABLE, DbResponse: RESPONSE_TABLE })) {
      const unknownId = Math.max(...Object.values(table).map((entry) => entry.id)) + 1;
      const writer = new WireWriter();
      writer.writeMapHeader(1);
      writer.writeUnsigned(unknownId);
      writer.writeNil();
      const bytes = writer.finish();
      const decode = type === 'DbRequest' ? decodeDbRequest : decodeDbResponse;
      try {
        decode(bytes);
        expect.unreachable('decode must reject the unknown identifier');
      } catch (err) {
        expect(err).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind).toBe('invalid-identifier');
      }
    }
  });
});

function strictKindOf(run: () => unknown): WireStrictErrorKind | 'no-error' {
  try {
    run();
  } catch (err) {
    if (err instanceof WireStrictError) {
      return err.kind;
    }
    throw err;
  }
  return 'no-error';
}

describe('root codec slice: struct payload members (Rust parity)', () => {
  it('an unsigned member no field owns is ignored, as a derived struct without deny_unknown_fields does', () => {
    // {18: {0: 9, 3: nil}}: `tx_rolled_back` plus an unknown member 3.
    const bytes = new Uint8Array([0x81, 0x12, 0x82, 0x00, 0x09, 0x03, 0xc0]);
    expect(decodeDbResponse(bytes)).toEqual({ kind: 'tx_rolled_back', tx_handle: 9 });
  });

  it('a repeated member is a decode error', () => {
    // {18: {0: 9, 0: 9}}
    const bytes = new Uint8Array([0x81, 0x12, 0x82, 0x00, 0x09, 0x00, 0x09]);
    expect(strictKindOf(() => decodeDbResponse(bytes))).toBe('decode');
  });

  it('a missing member is a decode error', () => {
    // {18: {}}
    const bytes = new Uint8Array([0x81, 0x12, 0x80]);
    expect(strictKindOf(() => decodeDbResponse(bytes))).toBe('decode');
  });

  it('a pinned object default is fresh per decode', () => {
    // map3 {1: "db0", 2: ReadQuery{0: TableRef "users"}, 3: 50}: `from` is a
    // REQUIRED member and `select` is OMITTED (the pinned `default_select`).
    const omittedSelect = new Uint8Array([
      0x81, (REQUEST_TABLE.create_cursor as RootVariantEntry).id,
      0x83, 0x01, 0xa3, 0x64, 0x62, 0x30,
      0x02, 0x81, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73,
      0x03, 0x32,
    ]);
    const first = decodeDbRequest(omittedSelect);
    const second = decodeDbRequest(omittedSelect);
    expect(first.query).toEqual({
      from: { repo: 'main', table: 'users' },
      select: { items: ['all'], distinct: false },
      where: null, group_by: null, order_by: null, pagination: 'None',
      count_total: false, temporal: 'latest', with_version: false, explain: false,
    });
    expect(second.query).toEqual(first.query);
    expect(second.query).not.toBe(first.query);
    const firstSelect = (first.query as { select: { items: unknown[] } }).select;
    const secondSelect = (second.query as { select: { items: unknown[] } }).select;
    expect(secondSelect).not.toBe(firstSelect);
    expect(secondSelect.items).not.toBe(firstSelect.items);
    firstSelect.items.push('mutated');
    expect(secondSelect).toEqual({ items: ['all'], distinct: false });
    expect(secondSelect.items).toEqual(['all']);
  });


  it('a pinned array default is copied per application, on decode and encode', () => {
    // Regression: `create_scram_user.roles` carries the pinned Rust default
    // `dv: []` — a shared table constant. Handing out the raw array would let
    // one application mutate every later one.
    const encoded = encodeDbRequest({ op: 'create_scram_user', name: 'u', password: 'p' });
    const first = decodeDbRequest(encoded);
    expect(first.roles).toEqual([]);
    (first.roles as string[]).push('mutated');
    expect(decodeDbRequest(encoded).roles).toEqual([]);
    // Decode path: a hand-built payload map without the `roles` member
    // ({create_scram_user: {0: "u", 1: "p"}}).
    const id = (REQUEST_TABLE.create_scram_user as RootVariantEntry).id;
    const bytes = new Uint8Array([0x81, id, 0x82, 0x00, 0xa1, 0x75, 0x01, 0xa1, 0x76]);
    const third = decodeDbRequest(bytes);
    expect(third.roles).toEqual([]);
    (third.roles as string[]).push('mutated');
    expect(decodeDbRequest(bytes).roles).toEqual([]);
  });


  it('a scalar where a nested slice STRUCT is expected is decode, not invalid-shape', () => {
    // {shape_stats_page(12): {0: 0}} — member `page` is the nested struct
    // `ShapeStatsPage`; the Rust decoder classifies the scalar mismatch as
    // `Decode` (typed_error_contract.rs CASES line "wrong payload type").
    const id = (RESPONSE_TABLE.shape_stats_page as RootVariantEntry).id;
    const bytes = new Uint8Array([0x81, id, 0x81, 0x00, 0x00]);
    expect(strictKindOf(() => decodeDbResponse(bytes))).toBe('decode');
  });
});
