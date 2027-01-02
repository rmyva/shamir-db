/**
 * Round C4a acceptance item 4: the SHARED VECTORS and the exhaustiveness
 * control for the new root variants and the externally tagged enum family.
 * Split out of `root-ext-enum.test.ts` by concern: this file owns the
 * round trip of every new `root` accept vector, the exhaustiveness control
 * (the supported set equals the generated selection; every `root` accept
 * vector is handled or in the explicit count-checked outside list) and the
 * reject-vector classes through the root codecs.
 *
 * The vector hex literals are derived BY HAND from the Rust oracle
 * `converted/read_side/visibility_tests.rs` and recounted twice; the recount
 * notes live next to each expectation below.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import {
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_ENUMS,
  DB_REQUEST_PAYLOAD_FIELDS,
  DB_RESPONSE_IDS,
  DB_RESPONSE_PAYLOAD_ENUMS,
  DB_RESPONSE_PAYLOAD_FIELDS,
} from '../../ids/generated/ids.gen.js';
import { decodeDbRequest, encodeDbRequest } from '../request.js';
import { decodeDbResponse, encodeDbResponse } from '../response.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
  readonly variant?: string;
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

function decodeOf(type: string): (bytes: Uint8Array) => Record<string, unknown> {
  return type === 'DbRequest' ? (bytes) => decodeDbRequest(bytes) : (bytes) => decodeDbResponse(bytes);
}

function encodeOf(type: string): (value: object) => Uint8Array {
  return type === 'DbRequest'
    ? (value) => encodeDbRequest(value as { op: string })
    : (value) => encodeDbResponse(value as { kind: string });
}

function tagOf(type: string): 'op' | 'kind' {
  return type === 'DbRequest' ? 'op' : 'kind';
}

function vectorByName(name: string): VectorRecord {
  const found = vectors.find((candidate) => candidate.name === name);
  if (found === undefined) {
    throw new Error(`missing vector "${name}"`);
  }
  return found;
}

/**
 * The decoded named-form payload of each NEW root accept vector (hand-derived
 * from the snapshot field tables and the oracle sample values of
 * `roots_side/request_tests.rs` lines 129-139 / 179-188 and
 * `response_tests.rs` lines 158-164).
 */
const NEW_ROOT_SAMPLES: Readonly<Record<string, Record<string, unknown>>> = {
  'dbrequest-wait-for-visibility': {
    query_version: 4,
    db: 'db0',
    repo: 'main',
    version: 42,
    visibility_wait: { variant: 'bounded', timeout_ms: 250 },
  },
  'dbrequest-tx-commit-none': {
    query_version: 4,
    visibility_wait: null,
    db: 'db0',
    tx_handle: 9,
  },
  'dbrequest-tx-commit-some-strict': {
    query_version: 4,
    visibility_wait: 'strict',
    db: 'db0',
    tx_handle: 9,
  },
  'dbresponse-visibility-observed-visible': {
    version: 7,
    visibility: 'visible',
  },
};

const NEW_ROOT_NAMES = Object.keys(NEW_ROOT_SAMPLES);

describe('round C4a: new root accept vectors round trip byte for byte', () => {
  it('every new root accept vector decodes to its EXACT named form and re-encodes byte for byte', () => {
    const failures: string[] = [];
    for (const name of NEW_ROOT_NAMES) {
      const vector = vectorByName(name);
      const decoded = decodeOf(vector.type)(bytesOfHex(vector.hex));
      const expected = { [tagOf(vector.type)]: vector.variant, ...NEW_ROOT_SAMPLES[name]! };
      const decodedJson = JSON.stringify(decoded);
      const expectedJson = JSON.stringify(expected);
      if (decodedJson !== expectedJson) {
        failures.push(`${name}: decoded ${decodedJson} != ${expectedJson}`);
        continue;
      }
      const reEncoded = hexOf(encodeOf(vector.type)(decoded));
      if (reEncoded !== vector.hex) {
        failures.push(`${name}: re-encoded ${reEncoded} != ${vector.hex}`);
      }
    }
    expect(failures, `${NEW_ROOT_NAMES.length} new root vectors`).toEqual([]);
    expect(NEW_ROOT_NAMES.length).toBe(4);
  });

  it('the new root vectors keep the oracle golden bytes (recounted by hand)', () => {
    // wait_for_visibility: 81 01 (map {1:), 85 00 04 (map5, {0:4), 01 a3 64 62 30
    // (1:"db0"), 02 a4 6d 61 69 6e (2:"main"), 03 2a (3:42), 04 81 01 81 00
    // cc fa (4: {1: {0: cc fa = UINT8 250}}). 25 bytes.
    // Recount #1 (byte enumeration, 25 bytes): 81 01 85 00 04 01 a3 64 62 30
    // 02 a4 6d 61 69 6e 03 2a 04 81 01 81 00 cc fa.
    // Recount #2 (group decomposition): [81 01]=2 + [85 00 04]=3 +
    // [01 a3 64 62 30]=5 + [02 a4 6d 61 69 6e]=6 + [03 2a]=2 +
    // [04 81 01 81 00 cc fa]=7 → 2+3+5+6+2+7 = 25.
    expect(vectorByName('dbrequest-wait-for-visibility').hex).toBe(
      '810185000401a364623002a46d61696e032a0481018100ccfa',
    );
    // tx_commit None: 81 06 (map {6:), 83 (map3) 00 04, 02 a3 d b 0, 03 09 —
    // 3 entries, visibility_wait OMITTED (skip_serializing_if). 12 bytes.
    expect(vectorByName('dbrequest-tx-commit-none').hex).toBe('810683000402a36462300309');
    // tx_commit Some(Strict): 84 (map4), visibility_wait written as the BARE
    // unit id 00. 14 bytes.
    expect(vectorByName('dbrequest-tx-commit-some-strict').hex).toBe('8106840004010002a36462300309');
    // visibility_observed: 81 01 (map {1:), 82 (map2) 00 07, 01 00 —
    // visibility = Visible = bare id 00. 7 bytes.
    expect(vectorByName('dbresponse-visibility-observed-visible').hex).toBe('81018200070100');
  });
});

describe('round C4a: exhaustiveness control', () => {
  const rootAccepts = vectors.filter((vector) => vector.family === 'root' && vector.kind === 'accept');

  it('the supported payload variants equal the generated table keys, plus the unit variants', () => {
    // `SLICE_PAYLOAD_VARIANTS` values are Sets: spread them (`Object.keys`
    // over a Set yields no own enumerable keys).
    expect([...SLICE_PAYLOAD_VARIANTS.DbRequest].sort()).toEqual(
      ['cancel_cursor', 'create_cursor', 'create_scram_user', 'execute', 'fetch_next',
        'get_ddl_op_status', 'get_record', 'add_auth_key', 'begin_auth_key_enrollment', 'list_auth_keys',
        'revoke_auth_key', 'set_replicator', 'set_superuser', 'tx_begin', 'tx_commit', 'tx_execute', 'tx_rollback',
        'wait_for_visibility', 'change_password_challenge', 'change_password_verify', 'repl',
        'logout', 'kick_sessions', 'open_rest_session', 'issue_rest_nonces'].sort(),
    );
    // Round C4c-2 item 2 adds the seeded adapter-riding `get_record`; round
    // C4d adds the seeded `repl` frame over the `ReplRequest` ext enum; the
    // cursor lanes add `create_cursor` (a real `DbRequest` variant in the
    // snapshot `wire-dictionary.json`, id 17, payload-backed via
    // `DB_REQUEST_PAYLOAD_FIELDS`); round C4m admits `execute` and
    // `tx_execute` over the adapter-owned `BatchRequest` = 21; the key-admin
    // lanes replace the four retired api-token variants (now JSON rejects
    // over tombstoned manifest slots) with the four `auth_key` variants; the
    // session-end and REST session lanes add two requests each.
    expect(SLICE_PAYLOAD_VARIANTS.DbRequest.size).toBe(25);
    // Round C4c-2 item 4 adds the seeded adapter-riding `tx_committed`;
    // round C4f item 2 adds the slice-backed `activity_page` (over the
    // seeded `ActivityPage`) and the slice-backed `ddl_op_status` (over the
    // seeded base58-member `DdlOpStatus`); round C4f item 4 adds the
    // slice-backed `status` (over the seeded `OperatorStatus`); the cursor
    // lanes add the payload-backed `cursor_page` (id 22) and `record` (id 27).
    expect([...SLICE_PAYLOAD_VARIANTS.DbResponse].sort()).toEqual(
      ['activity_page', 'as_of_visibility_timeout',
        'auth_keys_listed', 'auth_key_enrollment_challenge', 'auth_key_added', 'auth_key_revoked',
        'rest_session_opened', 'rest_nonces_issued',
        'cancel_outcome', 'change_password_challenge', 'cursor_closed', 'ddl_op_status', 'error', 'replicator_set',
        'shape_stats_page', 'status', 'superuser_set', 'tx_committed', 'tx_opened', 'tx_rolled_back', 'user_created',
        'visibility_observed', 'cursor_page', 'record', 'batch', 'tx_batch', 'repl', 'sessions_ended',
        'read_log', 'read_audit', 'server_metrics'].sort(),
    );
    // The api-token lane retires three variants (JSON rejects) and gains the
    // four key-admin responses plus `shape_stats_reset` = 25; the session-end
    // operations add `logout`/`kick_sessions` requests and `sessions_ended`, REST
    // adds two requests and two responses, the reads of the server itself (#2831)
    // three responses.
    expect(SLICE_PAYLOAD_VARIANTS.DbResponse.size).toBe(31);
  });

  it('every root accept vector is handled — the outside list is empty after the C4m execute admission', () => {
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
    // The shared fixture now carries 90 in-slice root accept vectors: five new
    // root responses are accepted; retired api-token lane vectors remain JSON
    // rejects (tombstoned manifest slots), and every remaining payload variant
    // has a generated table.
    expect(rootAccepts.length - outside.length).toBe(90);
  });

  it('every new root reject vector keeps its named class through the root codec', () => {
    const rejects = vectors.filter((vector) => vector.family === 'root' && vector.kind === 'reject');
    // Lower bound: later rounds may append additional root reject vectors.
    expect(rejects.length).toBeGreaterThanOrEqual(30);
    for (const vector of rejects) {
      try {
        decodeOf(vector.type)(bytesOfHex(vector.hex));
        expect.unreachable(`${vector.name} must be rejected`);
      } catch (err) {
        expect(err, vector.name).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind, vector.name).toBe(vector.error);
      }
    }
  });

  it('the no-variant worked-select root row round trips byte for byte', () => {
    // The single no-variant accept row decodes and re-encodes exactly
    // through the root codec (the detailed probes live in the dedicated
    // execute-roots tests).
    const frame = vectorByName('worked-select-address-city-place-order-slot');
    const decoded = decodeDbRequest(bytesOfHex(frame.hex));
    expect(decoded['op']).toBe('execute');
    expect(hexOf(encodeDbRequest(decoded))).toBe(frame.hex);
  });
});
