import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { UnsupportedRootVariantError, WireStrictError, type WireStrictErrorKind } from '../../primitives/errors.js';
import {
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_ENUMS,
  DB_REQUEST_PAYLOAD_FIELDS,
  DB_RESPONSE_IDS,
  DB_RESPONSE_PAYLOAD_ENUMS,
  DB_RESPONSE_PAYLOAD_FIELDS,
} from '../../ids/generated/ids.gen.js';
import { decodeDbRequest, encodeDbRequest } from '../request.js';
import { decodeDbResponse, encodeDbResponse, decodeFutureFault } from '../response.js';
import { WIRE_FAULT_CODE_LABELS } from '../../primitives/fault-codes.js';
import { WireWriter } from '../../primitives/writer.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly canonicalHex?: string;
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
  DbResponse: new Set<string>([...Object.keys(DB_RESPONSE_PAYLOAD_FIELDS), ...Object.keys(DB_RESPONSE_PAYLOAD_ENUMS)]),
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

// The wire-dictionary snapshot (same relative depth one step above the
// numeric-vectors URL) for snapshot-derived unit variant counts.
interface SnapshotType {
  readonly variants?: readonly { readonly shape: string }[];
}
const snapshot = JSON.parse(readFileSync(new URL('../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json', import.meta.url), 'utf8')) as { readonly types: Record<string, SnapshotType> };

function snapshotUnitCount(root: string): number {
  const variants = snapshot.types[root]?.variants;
  if (variants === undefined) {
    throw new Error(`snapshot root "${root}" has no variants`);
  }
  return variants.filter((variant) => variant.shape === 'unit').length;
}

const UNIT_COUNTS: Readonly<Record<string, number>> = {
  DbRequest: Object.values(REQUEST_TABLE).filter((entry) => entry.unit).length,
  DbResponse: Object.values(RESPONSE_TABLE).filter((entry) => entry.unit).length,
};

/**
 * The retired bare-row root accept frame `record-root` once carried — the
 * bare Direct row `07` as the whole `record` payload (hex `811b810007`) —
 * is refused by the authoritative Rust decoder: `DbResponse::Record` carries
 * a wire-mode `QueryRecord` (`db_message.rs` 830-833) and the wire-mode
 * visitor refuses bare scalars (`query_record.rs`: `scalar is not a numeric
 * row record`). The fixture row now pins the CURRENT record-root envelope
 * and round-trips with all 58 root accepts; the refusal is pinned below
 * against the literal retired bytes.
 */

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
      // A lane #2618 row carries the unknown member its reply codec SKIPS,
      // so the canonical re-encode drops it: compare against the row's
      // `canonicalHex` when the row carries one.
      const expected = vector.canonicalHex ?? vector.hex;
      if (hexOf(reEncoded) !== expected) {
        failures.push(`${vector.name}: re-encoded ${hexOf(reEncoded)} != ${expected}`);
      }
    }
    expect(failures).toEqual([]);
    // Derived: EVERY root accept vector was tested (the exhaustive test
    // below already proves none lies outside the slice), so the tested
    // count equals the full accept inventory of the fixture.
    expect(tested).toBe(rootAccepts.length);
  });

  it('the retired bare-row record accept is refused with the decode class (numeric rows only)', () => {
    // Rust oracle: db_message.rs `Record { record: QueryRecord }` decodes its
    // member in wire mode, where bare scalars are refused
    // (query_record.rs `scalar is not a numeric row record`). The canonical
    // §14 envelope for the same logical row is `81 1b 81 18 81 00 07`.
    expect(() => decodeDbResponse(bytesOfHex('811b810007'))).toThrowError(
      expect.objectContaining({ kind: 'decode', message: 'QueryRecord: scalar is not a numeric row record' }),
    );
    // The fixture row itself now carries the current wire-mode record
    // envelope and decodes cleanly through the root codec.
    const vector = vectorByName('record-root');
    expect(vector.hex).toBe('811b810081168100c40581c4010101');
    expect(() => decodeDbResponse(bytesOfHex(vector.hex))).not.toThrow();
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
    // Derived: the exact number of NON-NIL unit root accept vectors in the
    // fixture, recomputed from rootAccepts and the generated tables.
    const unitAccepts = rootAccepts.filter(
      (vector) =>
        vector.nilForm !== true &&
        (vector.type === 'DbRequest' ? REQUEST_TABLE : RESPONSE_TABLE)[vector.variant as string]?.unit === true,
    ).length;
    expect(tested).toBe(unitAccepts);
  });

  it('every known payload variant is supported; encode fails closed on missing members and unknown names', () => {
    // Round C4m: `execute`/`tx_execute` gained payload readers over the
    // BatchRequest adapter, so NO unsupported known payload variant remains
    // in either root. Encoding one WITHOUT its required members is the
    // strict invalid-shape class, and only an UNKNOWN variant name still
    // raises UnsupportedRootVariantError.
    expect(() => encodeDbRequest({ op: 'execute' })).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
    try {
      encodeDbRequest({ op: 'no_such_variant' } as { op: string });
      expect.unreachable('encode must reject the unknown variant name');
    } catch (err) {
      expect(err).toBeInstanceOf(UnsupportedRootVariantError);
      expect((err as UnsupportedRootVariantError).root).toBe('DbRequest');
      expect((err as UnsupportedRootVariantError).variant).toBe('no_such_variant');
    }
  });

  it('ZERO accept vectors lie outside the slice (no-variant vectors must round-trip byte for byte)', () => {
    // Strict but routed: a root accept vector WITHOUT a variant is HANDLED
    // when it decodes and re-encodes byte for byte through the root codec;
    // only a failure (or a variant-carrying vector outside the slice)
    // counts as outside.
    const failures: string[] = [];
    const outside = rootAccepts.filter((vector) => {
      if (inSlice(vector.type, vector.variant)) {
        return false;
      }
      if (vector.variant !== undefined) {
        return true;
      }
      try {
        const decoded = decodeOf(vector.type)(bytesOfHex(vector.hex));
        if (hexOf(encodeOf(vector.type)(decoded)) !== vector.hex) {
          failures.push(`${vector.name}: re-encoded bytes differ from the vector hex`);
        }
      } catch (error) {
        failures.push(`${vector.name}: ${(error as Error).message}`);
      }
      return false;
    });
    expect(outside.map((vector) => vector.name)).toEqual([]);
    expect(failures).toEqual([]);
  });

  it('a supported UNIT variant followed by a second root entry is multiple-entries, not UnsupportedRootVariant', () => {
    // Round C4m moved `execute` INTO the slice, so the multi-entry control
    // now rides the unit `ping` variant (the first entry parses, then the
    // second key parses before `multiple-entries` — Rust external_enum.rs
    // order, primitives/reader.ts readExternalEnum).
    const writer = new WireWriter();
    writer.writeMapHeader(2);
    writer.writeUnsigned((REQUEST_TABLE.ping as RootVariantEntry).id);
    writer.writeNil();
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
      expect(units.length).toBe(snapshotUnitCount(type));
      for (const [wire, entry] of units) {
        const bytes = encodeOf(type)({ [type === 'DbRequest' ? 'op' : 'kind']: wire });
        expect(hexOf(bytes)).toBe(hexOf(new Uint8Array([entry.id])));
        const decoded = decodeOf(type)(bytes);
        const tag = type === 'DbRequest' ? 'op' : 'kind';
        expect(decoded[tag]).toBe(wire);
      }
    }
  });

  it('the unit variant counts match the snapshot-derived variant shapes per root', () => {
    expect(UNIT_COUNTS.DbRequest).toBe(snapshotUnitCount('DbRequest'));
    expect(UNIT_COUNTS.DbResponse).toBe(snapshotUnitCount('DbResponse'));
  });

  it('the four key-admin request and response root variants pin their manifest ids and round-trip', () => {
    const authKeyView = { kid: 'k-1', algorithm: 'ed25519', public_key: new Uint8Array([1, 2, 3]), fingerprint: 'fp', label: 'lab', created_at_ns: 1000, revoked_at_ns: null, credential_version: 4 };
    const requests: readonly { wire: string; id: number; value: Record<string, unknown> }[] = [
      { wire: 'list_auth_keys', id: 28, value: { op: 'list_auth_keys', for_user: 'alice' } },
      { wire: 'begin_auth_key_enrollment', id: 29, value: { op: 'begin_auth_key_enrollment', for_user: null, algorithm: 'ed25519', public_key: new Uint8Array([1, 2, 3]), label: 'lab' } },
      { wire: 'add_auth_key', id: 30, value: { op: 'add_auth_key', for_user: 'bob', challenge_id: 'ch-1', public_key: new Uint8Array([4, 5]), signature: new Uint8Array([6, 7, 8]) } },
      { wire: 'revoke_auth_key', id: 31, value: { op: 'revoke_auth_key', for_user: null, kid: 'k-1' } },
      { wire: 'open_rest_session', id: 34, value: { op: 'open_rest_session', authority: 'db.example.com:8443' } },
      { wire: 'issue_rest_nonces', id: 35, value: { op: 'issue_rest_nonces', count: 4 } },
    ];
    const responses: readonly { wire: string; id: number; value: Record<string, unknown> }[] = [
      { wire: 'auth_keys_listed', id: 28, value: { kind: 'auth_keys_listed', keys: [authKeyView] } },
      { wire: 'auth_key_enrollment_challenge', id: 29, value: { kind: 'auth_key_enrollment_challenge', challenge_id: 'ch-1', nonce: new Uint8Array([7, 8, 9]), expires_at_ns: 5000 } },
      { wire: 'auth_key_added', id: 30, value: { kind: 'auth_key_added', key: { ...authKeyView, revoked_at_ns: 42 } } },
      { wire: 'auth_key_revoked', id: 31, value: { kind: 'auth_key_revoked', kid: 'k-1' } },
      { wire: 'rest_session_opened', id: 33, value: { kind: 'rest_session_opened', handle: new Uint8Array(32).fill(1), generation: 2, generation_nonce: new Uint8Array(32).fill(3), certificate_sha256: new Uint8Array(32).fill(4), expires_at_ns: 5000, query_version_min: 2, query_version_max: 7 } },
      { wire: 'rest_nonces_issued', id: 34, value: { kind: 'rest_nonces_issued', nonces: new Uint8Array(64).fill(9), ttl_ms: 30000 } },
    ];
    for (const sample of [...requests, ...responses]) {
      const type = 'op' in sample.value ? 'DbRequest' : 'DbResponse';
      const bytes = encodeOf(type)(sample.value);
      expect(bytes[0]).toBe(0x81);
      expect(bytes[1]).toBe(sample.id);
      const decoded = decodeOf(type)(bytes);
      expect(JSON.stringify(decoded)).toBe(JSON.stringify(sample.value));
      expect(hexOf(encodeOf(type)(decoded))).toBe(hexOf(bytes));
    }
  });

  it('the optional query-version members of rest_session_opened are not required on decode', () => {
    // The encoder cannot produce a five-member grant: it writes these
    // absent plain Option members as nil, so write the legacy frame directly.
    const writer = new WireWriter();
    writer.writeMapHeader(1);
    writer.writeUnsigned(RESPONSE_TABLE['rest_session_opened']!.id);
    writer.writeMapHeader(5);
    writer.writeUnsigned(0); writer.writeBin(new Uint8Array(32).fill(1)); // handle
    writer.writeUnsigned(1); writer.writeUnsigned(2); // generation
    writer.writeUnsigned(2); writer.writeBin(new Uint8Array(32).fill(3)); // generation_nonce
    writer.writeUnsigned(3); writer.writeBin(new Uint8Array(32).fill(4)); // certificate_sha256
    writer.writeUnsigned(4); writer.writeUnsigned(5000); // expires_at_ns
    const bytes = writer.finish();
    expect(bytes[2]).toBe(0x85); // The range members are absent.
    const decoded = decodeOf('DbResponse')(bytes);
    expect(decoded['query_version_min']).toBe(null);
    expect(decoded['query_version_max']).toBe(null);
    const recoded = encodeOf('DbResponse')(decoded);
    expect(recoded[2]).toBe(0x87); // canonical seven-member form
    expect(JSON.stringify(decodeOf('DbResponse')(recoded))).toBe(JSON.stringify(decoded));
  });

  it('a repeated member id is refused whether the payload knows it or not', () => {
    const decode = decodeOf('DbResponse');
    const nonces = new Uint8Array([1, 2, 3, 4]);
    const frame = (ids: readonly number[]) => {
      const writer = new WireWriter();
      writer.writeMapHeader(1);
      writer.writeUnsigned(RESPONSE_TABLE['rest_nonces_issued']!.id);
      writer.writeMapHeader(ids.length);
      for (const id of ids) {
        writer.writeUnsigned(id);
        if (id === 0) writer.writeBin(nonces);
        else if (id === 1) writer.writeUnsigned(42);
        else writer.writeNil();
      }
      return writer.finish();
    };
    const expected = { kind: 'rest_nonces_issued', nonces, ttl_ms: 42 };
    expect(decode(frame([0, 1]))).toEqual(expected);
    for (const ids of [[0, 0, 1], [0, 1, 200, 200]]) {
      expect(() => decode(frame(ids))).toThrowError(
        expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
      );
    }
    expect(decode(frame([0, 1, 200]))).toEqual(expected);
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
    // map4 {1: "db0", 2: ReadQuery{0: TableRef "users"}, 3: 50, 4: scopes}:
    // `from` is a REQUIRED member, `select` is OMITTED (the pinned
    // `default_select`) and member 4 `scopes` is mandatory at v5
    // (db_message.rs CreateCursor; the SS B.6 scope table `[[repo, bin16]]`).
    const omittedSelect = new Uint8Array([
      0x81, (REQUEST_TABLE.create_cursor as RootVariantEntry).id,
      0x84, 0x01, 0xa3, 0x64, 0x62, 0x30,
      0x02, 0x81, 0x00, 0xa5, 0x75, 0x73, 0x65, 0x72, 0x73,
      0x03, 0x32,
      0x04, 0x91, 0x92, 0xa4, 0x6d, 0x61, 0x69, 0x6e, 0xc4, 0x10,
      0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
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

  it('all present nested codes are retained under a future root code 65535', () => {
    const bytes = bytesOfHex('810e8200cdffff7f01');
    expect(decodeFutureFault(bytes)).toEqual({ kind: 'error', code: 'unknown_fault(65535)' });
  });

  it('reads and writes an unknown fault without losing its future numeric code', () => {
    const bytes = bytesOfHex('810e8100cdffff');
    const decoded = decodeFutureFault(bytes);
    expect(decoded).toEqual({ kind: 'error', code: 'unknown_fault(65535)' });
    expect(encodeDbResponse(decoded!)).toEqual(bytes);
  });

  it('preserves a future code in transaction abort reason decode', () => {
    const bytes = bytesOfHex('811181008400010101028100cdffff07c2');
    expect(decodeFutureFault(bytes)).toMatchObject({
      kind: 'tx_committed',
      transaction: { status: 'aborted', reason: { code: 'unknown_fault(65535)' }, materialized: false },
    });
  });

  it('every shared fault-code label round-trips an error reply', () => {
    for (const label of WIRE_FAULT_CODE_LABELS) {
      if (label === undefined) continue;
      // `ambiguous_output` (code 13) requires an op trace and a column.
      const payload = label === 'ambiguous_output'
        ? { kind: 'error', code: label, op_trace: [], column: 0 }
        : { kind: 'error', code: label };
      const decoded = decodeDbResponse(encodeDbResponse(payload));
      expect(decoded).toEqual(payload);
    }
    expect(() => encodeDbResponse({ kind: 'error', code: 'unknown_code' })).toThrow();
    expect(hexOf(encodeDbResponse({ kind: 'error', code: 'cursor_temporal_not_supported' })))
      .toBe('810e810025');
    expect(decodeDbResponse(bytesOfHex('810e810025')))
      .toEqual({ kind: 'error', code: 'cursor_temporal_not_supported' });
    // M1: legacy input alias `already_exists` encodes code 43 and decodes canonically.
    const alias = encodeDbResponse({ kind: 'error', code: 'already_exists' });
    expect(hexOf(alias)).toBe('810e81002b');
    expect(decodeDbResponse(alias)).toEqual({ kind: 'error', code: 'exists' });
    expect(hexOf(encodeDbResponse({ kind: 'error', code: 'exists' }))).toBe('810e81002b');
    expect(hexOf(encodeDbResponse({ kind: 'error', code: 'cursor_not_found' }))).toBe('810e810029');
    expect(decodeDbResponse(bytesOfHex('810e810022')))
      .toEqual({ kind: 'error', code: 'cursor_expired' });
  });
});

describe('root codec slice: strictness on the encode side', () => {
  it('wrong member type is a TypeError, missing required member is invalid-shape', () => {
    expect(() => encodeDbResponse({ kind: 'error', code: 7, message: 'no row' })).toThrowError(TypeError);
    expect(() => encodeDbResponse({ kind: 'error', code: 'unknown_code' })).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
    expect(() => encodeDbResponse({ kind: 'error', code: 'x', message: 'y', extra: 1 })).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
    // An Option member absent from the value is None and encodes as canonical nil.
    const absent = encodeDbRequest({ op: 'set_superuser', user: 'bob', on: true });
    expect(hexOf(absent)).toBe('810b8300a3626f6201c302c0');
    // A REQUIRED member that is explicitly null/undefined is NOT None: it flows
    // to its typed writer and is rejected (string members here).
    expect(() => encodeDbResponse({ kind: 'error', code: null, message: 'x' })).toThrowError(TypeError);
    expect(() => encodeDbResponse({ kind: 'error', code: undefined, message: 'x' })).toThrowError(TypeError);
    // An Option member that is explicitly undefined (not just absent) is None.
    const undefinedOption = encodeDbRequest({ op: 'set_superuser', user: 'bob', on: true, hmac: undefined });
    expect(hexOf(undefinedOption)).toBe('810b8300a3626f6201c302c0');
  });

  it('a string with a lone surrogate is rejected on encode instead of being silently replaced', () => {
    // Numeric round: the error payload is the `WireFault` map, so a lone surrogate never reaches `writeStr` — an unknown fault-code label (or the retired `message` member) is refused as invalid-shape, exactly like Rust's `WireFault::validate` on the serialize path.
    expect(() => encodeDbResponse({ kind: 'error', code: '\uD800' })).toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
    expect(() => encodeDbResponse({ kind: 'error', code: 'ok', message: 'a\uDC00b' })).toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
  });
});
