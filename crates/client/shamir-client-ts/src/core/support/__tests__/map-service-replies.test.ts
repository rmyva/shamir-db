/**
 * The frozen map-result service receipts (reply ids 11, 12, 15, 16, 17, 20,
 * 26 and 27; `docs/dev-artifacts/design/field-id-wire-map-results.md` §8).
 * Reply 16 (`AccessReceiptDto`: op-kind 0 tree, 1-3 chmod/chown/chgrp acks)
 * and reply 27 (`BackupReceiptDto`: start/status/cancel) are op-kind
 * envelopes (`read/receipts/service/access_tree.rs`,
 * `read/receipts/base/backup_receipt.rs`).
 *
 * Every accept row decodes through the production `QUERY_RECORD_ADAPTER` to
 * its expected plain object and re-encodes byte for byte. Since lane
 * #2618(b) ("inside one major a client skips what it does not know") the
 * 13 `*-unknown-member` rows are ACCEPT rows (the unknown member is
 * skipped, the re-encode is the canonical frame); the reject rows keep
 * their shared refusal class. All 68 rows come from `numeric_vectors.json`.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { QUERY_RECORD_ADAPTER } from '../wire-dict/adapters/impl/c4k/query-record.js';
// Side-effect import: the typed reply id 16 payload reads its `ResourceRef`
// member through the published slice codec (`adapters/slice-codec.ts`), so
// the wire dictionary root must be loaded before the adapter runs.
import '../wire-dict/root/request.js';
import { WireStrictError } from '../wire-dict/primitives/errors.js';
import { MAX_SKIP_DEPTH, StrictReader, type WireMap, type WireMapEntry, type WireValue } from '../wire-dict/primitives/reader.js';
import { WireWriter } from '../wire-dict/primitives/writer.js';

interface VectorRecord {
  readonly name: string;
  readonly kind: 'accept' | 'reject';
  readonly error?: string;
  readonly hex: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

function vectorRow(name: string): VectorRecord {
  const row = vectors.find((candidate) => candidate.name === name);
  if (row === undefined) {
    throw new Error(`vector ${name} not found in numeric_vectors.json`);
  }
  return row;
}

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2, `${hex} is even-length hex`).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

const BUDGET = 5;

function adapterRead(bytes: Uint8Array): unknown {
  const reader = new StrictReader(bytes);
  const value = QUERY_RECORD_ADAPTER.read(reader, BUDGET);
  reader.finish();
  return value;
}

/** Structurally decode a frame with the generic reader (integer map keys
 * preserved), mutate it, and re-encode — the lane #2618(b) tests never
 * hand-copy the mutated bytes. */
function readGeneric(bytes: Uint8Array): WireMap {
  const reader = new StrictReader(bytes);
  const value = reader.readValue();
  reader.finish();
  if (typeof value !== 'object' || value === null || !Array.isArray((value as WireMap).entries)) {
    throw new Error(`fixture ${hexOf(bytes)} is not a MessagePack map`);
  }
  return value as WireMap;
}

/** Decode any MessagePack value, preserving integer map keys. */
function readGenericValue(bytes: Uint8Array): WireValue {
  const reader = new StrictReader(bytes);
  const value = reader.readValue();
  reader.finish();
  return value;
}

function writeGeneric(value: WireValue): string {
  const writer = new WireWriter();
  writer.writeValue(value);
  return hexOf(writer.finish());
}

/** Append one more entry with the SAME key as the payload's last entry
 * (the duplicated-unknown-id refusal frame). */
function withDuplicatedLastEntry(hex: string): string {
  const value = readGeneric(bytesOf(hex));
  const entries: WireMapEntry[] = [...value.entries];
  const payload = entries[0]!.value as WireMap;
  const payloadEntries: WireMapEntry[] = [...payload.entries];
  const last = payloadEntries[payloadEntries.length - 1]!;
  payloadEntries.push({ key: last.key, value: last.value });
  entries[0] = { key: entries[0]!.key, value: { entries: payloadEntries } };
  return writeGeneric({ entries });
}

/** Replace the payload's last entry value (the unknown member's value)
 * with the given bytes. */
function withReplacedLastValue(hex: string, valueBytes: Uint8Array): string {
  const value = readGeneric(bytesOf(hex));
  const entries: WireMapEntry[] = [...value.entries];
  const payload = entries[0]!.value as WireMap;
  const payloadEntries: WireMapEntry[] = [...payload.entries];
  const last = payloadEntries[payloadEntries.length - 1]!;
  payloadEntries[payloadEntries.length - 1] = { key: last.key, value: readGenericValue(valueBytes) };
  entries[0] = { key: entries[0]!.key, value: { entries: payloadEntries } };
  return writeGeneric({ entries });
}

/** `'91' * k + '90'` built with the writer, never a hex literal. */
function nestedArrays(k: number): Uint8Array {
  const writer = new WireWriter();
  const build = (remaining: number): void => {
    if (remaining === 0) {
      writer.writeArrayHeader(0);
      return;
    }
    writer.writeArrayHeader(1);
    build(remaining - 1);
  };
  build(k);
  return writer.finish();
}

function adapterRoundTrip(bytes: Uint8Array): string {
  const reader = new StrictReader(bytes);
  const value = QUERY_RECORD_ADAPTER.read(reader, BUDGET);
  reader.finish();
  const writer = new WireWriter();
  QUERY_RECORD_ADAPTER.write(writer, value, BUDGET);
  return hexOf(writer.finish());
}

const ACCEPT_EXPECTED: Readonly<Record<string, unknown>> = {
  'typed-reply-list-subscriptions-accept': {
    typedReply: 11,
    subscriptions: [{
      name: 's',
      upstream: 'u',
      publication: 'p',
      profile: 'f',
      binding_version: 1n,
      binding_generation: 1n,
      binding_destinations: [{ db: 'd', repo: 'r' }],
      state: 'active',
    }],
  },
  'typed-reply-list-publications-accept': {
    typedReply: 12,
    publications: [{ name: 'p', scopes: [{ db: 'd' }] }],
  },
  'typed-reply-repo-receipt-accept': {
    typedReply: 15,
    op_kind: 'describe_repo',
    payload: {
      describe_repo: 'r',
      repo: 'd',
      engine: 'engine',
      durability: {
        wal_commit: 'buffered',
        wal_retention_max_bytes: 4096n,
        on_wal_retention_exceeded: 'refuse_writes',
        replication_serve: 'durable',
      },
      durability_override: null,
    },
  },
  'typed-reply-access-tree-accept': {
    typedReply: 16,
    op_kind: 'access_tree',
    payload: {
      resources: {
        name: 'root',
        kind: 'root',
        owner: 0n,
        mode: 511,
        setuid: true,
        children: [],
      },
      functions: [{
        name: 'f',
        kind: 'function',
        owner: 0n,
        mode: 511,
        setuid: false,
        builtin: true,
      }],
      principals: { users: [{ id: 1n, name: 'alice' }], groups: [] },
    },
  },
  'typed-reply-access-chmod-ack-accept': {
    typedReply: 16,
    op_kind: 'chmod',
    payload: {
      resource: { variant: 'Table', table: ['db', 'main', 'users'] },
      mode: 488,
    },
  },
  'typed-reply-access-chown-ack-accept': {
    typedReply: 16,
    op_kind: 'chown',
    payload: {
      resource: { variant: 'Database', database: 'db' },
      owner: 42n,
    },
  },
  'typed-reply-access-chgrp-ack-accept': {
    typedReply: 16,
    op_kind: 'chgrp',
    payload: {
      resource: { variant: 'Function', function: 'f' },
      group: 3n,
    },
  },
  'typed-reply-access-chgrp-ack-clear': {
    typedReply: 16,
    op_kind: 'chgrp',
    payload: {
      resource: { variant: 'Function', function: 'f' },
      group: null,
    },
  },
  'typed-reply-backup-start-accept': {
    typedReply: 27,
    op_kind: 'start',
    payload: { backup_id: 'ob-1', destination: '/backups' },
  },
  'typed-reply-backup-status-accept': {
    typedReply: 27,
    op_kind: 'status',
    payload: {
      backup_id: 'ob-1',
      destination: '/backups',
      dest_dir: '/backups/d',
      started_at_unix_ns: '123',
      running: true,
      cancel_requested: false,
      stage: 'Hash',
      progress: {
        stage: 'Hash',
        started_at_unix_ns: '123',
        per_repo: [{ repo: 'main', bytes_hashed: 10n, files_hashed: 2n }],
      },
      excluded_repos: ['tmp'],
      repos_in_snapshot: 3n,
      repos_created_during: 1n,
      last_error: null,
    },
  },
  'typed-reply-backup-status-absent': {
    typedReply: 27,
    op_kind: 'status',
    payload: {
      backup_id: 'ob-1',
      destination: '/backups',
      started_at_unix_ns: '123',
      running: false,
      cancel_requested: false,
      stage: 'Idle',
      progress: { stage: 'Idle', started_at_unix_ns: '0', per_repo: [] },
      excluded_repos: [],
      repos_in_snapshot: 0n,
      repos_created_during: 0n,
    },
  },
  'typed-reply-backup-status-explicit-nil': {
    typedReply: 27,
    op_kind: 'status',
    payload: {
      backup_id: 'ob-1',
      destination: '/backups',
      dest_dir: null,
      started_at_unix_ns: '123',
      running: true,
      cancel_requested: false,
      stage: 'Idle',
      progress: { stage: 'Idle', started_at_unix_ns: '0', per_repo: [] },
      excluded_repos: [],
      repos_in_snapshot: 0n,
      repos_created_during: 0n,
      last_error: null,
      schedule: null,
    },
  },
  'typed-reply-backup-cancel-accept': {
    typedReply: 27,
    op_kind: 'cancel',
    payload: { cancelled: true },
  },
  'typed-reply-function-validator-receipt-accept': {
    typedReply: 17,
    op_kind: 'describe_function',
    payload: {
      name: 'f',
      lang: 'wasm',
      optimize: 'auto',
      tier: { tier: 'optimized', mode: 'never', calls_observed: 3n, upgrade_state: 'done' },
      state: { kind: 'unloadable', reason: 'oops' },
    },
  },
  'typed-reply-buffer-config-accept': {
    typedReply: 20,
    config: { max_bytes: 1024n, max_entries: 2n },
    op_kind: 'set',
    table: 't',
    repo: 'r',
  },
  'typed-reply-list-directory-accept': {
    typedReply: 26,
    target: 'users',
    entries: [{ name: 'alice', principal64: 7n, superuser: true }],
  },
};

// Lane #2618(b): every `*-unknown-member` row of these families is now a
// shared ACCEPT row (kind "accept", canonicalHex = the frame with the
// unknown member dropped). Each maps to its canonical accept twin here; the
// assertions decode the flipped frame and re-encode to the canonical bytes.
const FLIPPED_UNKNOWN_MEMBER_ROWS: Readonly<Record<string, string>> = {
  'typed-reply-list-subscriptions-unknown-member': 'typed-reply-list-subscriptions-accept',
  'typed-reply-list-publications-unknown-member': 'typed-reply-list-publications-accept',
  'typed-reply-repo-receipt-unknown-member': 'typed-reply-repo-receipt-accept',
  'typed-reply-access-tree-unknown-member': 'typed-reply-access-tree-accept',
  'typed-reply-access-chmod-ack-unknown-member': 'typed-reply-access-chmod-ack-accept',
  'typed-reply-access-chown-ack-unknown-member': 'typed-reply-access-chown-ack-accept',
  'typed-reply-access-chgrp-ack-unknown-member': 'typed-reply-access-chgrp-ack-accept',
  'typed-reply-function-validator-receipt-unknown-member': 'typed-reply-function-validator-receipt-accept',
  'typed-reply-buffer-config-unknown-member': 'typed-reply-buffer-config-accept',
  'typed-reply-list-directory-unknown-member': 'typed-reply-list-directory-accept',
  'typed-reply-backup-start-unknown-member': 'typed-reply-backup-start-accept',
  'typed-reply-backup-status-unknown-member': 'typed-reply-backup-status-accept',
  'typed-reply-backup-cancel-unknown-member': 'typed-reply-backup-cancel-accept',
};

const REJECT_NAMES = [
  'typed-reply-list-subscriptions-duplicate-member',
  'typed-reply-list-subscriptions-trailing-bytes',
  'typed-reply-list-subscriptions-wrong-role',
  'typed-reply-list-publications-duplicate-member',
  'typed-reply-list-publications-trailing-bytes',
  'typed-reply-list-publications-wrong-role',
  'typed-reply-repo-receipt-duplicate-member',
  'typed-reply-repo-receipt-trailing-bytes',
  'typed-reply-repo-receipt-wrong-role',
  'typed-reply-access-tree-duplicate-member',
  'typed-reply-access-tree-trailing-bytes',
  'typed-reply-access-tree-wrong-role',
  'typed-reply-access-chmod-ack-duplicate-member',
  'typed-reply-access-chmod-ack-trailing-bytes',
  'typed-reply-access-chmod-ack-wrong-role',
  'typed-reply-access-chown-ack-duplicate-member',
  'typed-reply-access-chown-ack-trailing-bytes',
  'typed-reply-access-chown-ack-wrong-role',
  'typed-reply-access-chgrp-ack-duplicate-member',
  'typed-reply-access-chgrp-ack-trailing-bytes',
  'typed-reply-access-chgrp-ack-wrong-role',
  'typed-reply-backup-start-duplicate-member',
  'typed-reply-backup-start-trailing-bytes',
  'typed-reply-backup-start-wrong-role',
  'typed-reply-backup-status-duplicate-member',
  'typed-reply-backup-status-trailing-bytes',
  'typed-reply-backup-status-wrong-role',
  'typed-reply-backup-cancel-duplicate-member',
  'typed-reply-backup-cancel-trailing-bytes',
  'typed-reply-backup-cancel-wrong-role',
  'typed-reply-function-validator-receipt-duplicate-member',
  'typed-reply-function-validator-receipt-trailing-bytes',
  'typed-reply-function-validator-receipt-wrong-role',
  'typed-reply-buffer-config-duplicate-member',
  'typed-reply-buffer-config-trailing-bytes',
  'typed-reply-buffer-config-wrong-role',
  'typed-reply-list-directory-duplicate-member',
  'typed-reply-list-directory-trailing-bytes',
  'typed-reply-list-directory-wrong-role',
] as const;

describe('frozen map-result service receipts: shared vectors', () => {
  it('takes the 68 shared rows by name', () => {
    expect(Object.keys(ACCEPT_EXPECTED).length).toBe(16);
    expect(Object.keys(FLIPPED_UNKNOWN_MEMBER_ROWS).length).toBe(13);
    expect(REJECT_NAMES.length).toBe(39);
    for (const name of Object.keys(ACCEPT_EXPECTED)) {
      const row = vectorRow(name);
      expect(row.kind, name).toBe('accept');
      expect(bytesOf(row.hex).length, name).toBeGreaterThan(0);
    }
    for (const name of REJECT_NAMES) {
      const row = vectorRow(name);
      expect(row.kind, name).toBe('reject');
      expect(row.error, name).toBe('decode');
      expect(bytesOf(row.hex).length, name).toBeGreaterThan(0);
    }
    expect(new Set([
      ...Object.keys(ACCEPT_EXPECTED), ...REJECT_NAMES,
      ...Object.keys(FLIPPED_UNKNOWN_MEMBER_ROWS),
    ]).size).toBe(68);
  });

  it('decodes every accept row to its expected object and re-encodes byte for byte', () => {
    for (const [name, expected] of Object.entries(ACCEPT_EXPECTED)) {
      const row = vectorRow(name);
      expect(adapterRead(bytesOf(row.hex)), name).toEqual(expected);
      expect(adapterRoundTrip(bytesOf(row.hex)), name).toBe(row.hex);
    }
  });

  it('refuses the remaining reject rows with the exact shared refusal class', () => {
    for (const name of REJECT_NAMES) {
      const row = vectorRow(name);
      let caught: unknown;
      try {
        adapterRead(bytesOf(row.hex));
      } catch (error) {
        caught = error;
      }
      expect(caught, `${name} must be refused`).toBeInstanceOf(WireStrictError);
      expect((caught as WireStrictError).kind, name).toBe(row.error);
    }
  });

  it.each(Object.entries(FLIPPED_UNKNOWN_MEMBER_ROWS))(
    'skips the unknown payload member in %s (canonical re-encode)',
    (name, canonical) => {
      const bytes = bytesOf(vectorRow(name).hex);
      expect(vectorRow(name).kind, name).toBe('accept');
      expect(adapterRead(bytes), name).toEqual(ACCEPT_EXPECTED[canonical]);
      expect(adapterRoundTrip(bytes), name).toBe(vectorRow(canonical).hex);
    },
  );

  it('keeps absent and explicitly nil double options distinct', () => {
    const decoded = adapterRead(bytesOf(vectorRow('typed-reply-repo-receipt-accept').hex)) as Record<string, unknown>;
    const payload = decoded['payload'] as Record<string, unknown>;
    expect(payload['durability_override']).toBeNull();
    expect('path' in payload).toBe(false);
    expect('lineage_id' in payload).toBe(false);
    expect('history_epoch' in payload).toBe(false);
  });

  it('refuses reserved reply ids 14 and 19 and keeps 22 as a row tag', () => {
    expect(() => adapterRead(bytesOf('810ec0'))).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'invalid-identifier' }),
    );
    expect(() => adapterRead(bytesOf('8113c0'))).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'invalid-identifier' }),
    );
    // Tag 22 is a numeric row, never a reply id: an empty row map is a
    // `decode` refusal, not `invalid-identifier`.
    expect(() => adapterRead(bytesOf('811680'))).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
  });

  it('accepts a nested unknown buffer-config member as direct bytes and via its named vector', () => {
    const directHex =
      '8114850981a17891c0008400cd0400010203030404010102a17403a172';
    const canonicalHex = vectorRow('typed-reply-buffer-config-accept').hex;
    const expected = ACCEPT_EXPECTED['typed-reply-buffer-config-accept'];
    expect(adapterRead(bytesOf(directHex))).toEqual(expected);
    expect(adapterRoundTrip(bytesOf(directHex))).toBe(canonicalHex);
    const vectorName = 'typed-reply-buffer-config-unknown-member';
    const vectorHex = vectorRow(vectorName).hex;
    expect(vectorRow(vectorName).kind).toBe('accept');
    expect(adapterRead(bytesOf(vectorHex)), vectorName).toEqual(expected);
    expect(adapterRoundTrip(bytesOf(vectorHex)), vectorName).toBe(canonicalHex);
    expect(adapterRead(bytesOf('811485cfffffffffffffffff810091c0008400cd0400010203030404010102a17403a172'))).toEqual(expected);
  });

  it('skips unknown publication scope members within the remaining depth budget', () => {
    const name = 'typed-reply-list-publications-accept';
    // Scope {9: unknown, 0: 'd'}. Lane #2618(b) counts every physical
    // container: subtract one level each for the envelope, the payload map,
    // the publications ARRAY, the publication map, the scopes ARRAY (each
    // vec member now costs one level), and the scope map.
    const budget = MAX_SKIP_DEPTH - 6;
    for (const value of ['80', '81a17891c0', `${'91'.repeat(budget - 1)}90`]) {
      const bytes = bytesOf(`810c8100918200a17001918209${value}00a164`);
      expect(adapterRead(bytes)).toEqual(ACCEPT_EXPECTED[name]);
      expect(adapterRoundTrip(bytes)).toBe(vectorRow(name).hex);
    }
    const tooDeep = `${'91'.repeat(budget)}90`;
    expect(() => adapterRead(bytesOf(`810c8100918200a17001918209${tooDeep}00a164`)))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('refuses duplicate unknown publication scope members encoded in different widths', () => {
    // Scope {9: {'x': [nil]}, uint8(9): nil, 0: 'd'}.
    expect(() => adapterRead(bytesOf('810c8100918200a1700191830981a17891c0cc09c000a164')))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('refuses duplicate buffer-config members as direct bytes', () => {
    expect(() =>
      adapterRead(
        bytesOf(
          '8114860981a17891c0cc09c0008400cd0400010203030404010102a17403a172',
        ),
      ),
    ).toThrowError(expect.objectContaining({ name: 'WireStrictError' }));
  });
  it('a duplicated unknown member id is refused in every flipped frame (lane #2618b)', () => {
    // Red on the old code: it refused ANY unknown member outright, so the
    // duplicate never even got as far as a duplicate check; now the first
    // unknown member is skipped and only the DUPLICATE is the `decode`
    // refusal (readFieldMap semantics, known or unknown ids).
    const failures: string[] = [];
    for (const name of Object.keys(FLIPPED_UNKNOWN_MEMBER_ROWS)) {
      const mutated = bytesOf(withDuplicatedLastEntry(vectorRow(name).hex));
      try {
        adapterRead(mutated);
        failures.push(`${name}: duplicated unknown member decoded`);
      } catch (error) {
        if (!(error instanceof WireStrictError)) failures.push(`${name}: ${String(error)}`);
      }
    }
    expect(failures).toEqual([]);
  });

  it('an op-kind envelope unknown member nests one level past the adjusted bound -> decode (lane #2618b)', () => {
    // Red on the old code: readOpKindRecord refused every unknown member
    // id, so no nesting bound existed to test. The repo receipt chain is
    // envelope readFieldMap (MAX) -> op-kind envelope map (MAX - 1) ->
    // skipValue(MAX - 2); a frame AT the bound decodes, one PAST it throws
    // the decode-class depth error. The `9: <value>` member of the shared
    // flipped repo-receipt row is replaced with the programmatic nesting.
    const base = vectorRow('typed-reply-repo-receipt-unknown-member').hex;
    const bound = MAX_SKIP_DEPTH - 2;
    const atBound = bytesOf(withReplacedLastValue(base, nestedArrays(bound - 1)));
    expect(adapterRead(atBound)).toEqual(ACCEPT_EXPECTED['typed-reply-repo-receipt-accept']);
    expect(adapterRoundTrip(atBound)).toBe(vectorRow('typed-reply-repo-receipt-accept').hex);
    const tooDeep = bytesOf(withReplacedLastValue(base, nestedArrays(bound)));
    expect(() => adapterRead(tooDeep))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
  });

  it('describe function carries the language version as optional member 9 (#2661)', () => {
    const base = readGeneric(bytesOf(vectorRow('typed-reply-function-validator-receipt-accept').hex));
    const outer = base.entries[0]!;
    const body = outer.value as WireMap;
    // The receipt is `{op_kind, payload}`: the payload is the member that is a map.
    const members = body.entries.map((entry) => {
      const value = entry.value as Partial<WireMap> | null;
      if (typeof value !== 'object' || value === null || !Array.isArray(value.entries)) return entry;
      return { key: entry.key, value: { entries: [...value.entries, { key: 9, value: 1 }] } };
    });
    const bytes = bytesOf(writeGeneric({ entries: [{ key: outer.key, value: { entries: members } }] }));
    const decoded = adapterRead(bytes) as { payload: Record<string, unknown> };
    expect(decoded.payload['lang_version']).toBe(1);
    expect(adapterRoundTrip(bytes)).toBe(hexOf(bytes));
  });
});
