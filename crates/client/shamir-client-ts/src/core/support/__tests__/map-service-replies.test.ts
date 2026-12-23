/**
 * The frozen map-result service receipts (reply ids 11, 12, 15, 16, 17, 20,
 * 26 and 27; `docs/dev-artifacts/design/field-id-wire-map-results.md` §8).
 * Reply 16 (`AccessReceiptDto`: op-kind 0 tree, 1-3 chmod/chown/chgrp acks)
 * and reply 27 (`BackupReceiptDto`: start/status/cancel) are op-kind
 * envelopes (`read/receipts/service/access_tree.rs`,
 * `read/receipts/base/backup_receipt.rs`).
 *
 * Every accept row decodes through the production `QUERY_RECORD_ADAPTER` to
 * its expected plain object and re-encodes byte for byte; every reject row
 * (duplicate member, unknown member, trailing bytes, wrong role) fails with
 * the exact shared vector class. The 68 rows are read by name from
 * `numeric_vectors.json` (the same corpus the Rust goldens use).
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { QUERY_RECORD_ADAPTER } from '../wire-dict/adapters/impl/c4k/query-record.js';
// Side-effect import: the typed reply id 16 payload reads its `ResourceRef`
// member through the published slice codec (`adapters/slice-codec.ts`), so
// the wire dictionary root must be loaded before the adapter runs.
import '../wire-dict/root/request.js';
import { WireStrictError } from '../wire-dict/primitives/errors.js';
import { StrictReader } from '../wire-dict/primitives/reader.js';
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
    config: { max_bytes: 1024n, max_entries: 2n, flush_interval_ms: 3n, flush_batch_size: 4n },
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

const REJECT_NAMES = [
  'typed-reply-list-subscriptions-duplicate-member',
  'typed-reply-list-subscriptions-unknown-member',
  'typed-reply-list-subscriptions-trailing-bytes',
  'typed-reply-list-subscriptions-wrong-role',
  'typed-reply-list-publications-duplicate-member',
  'typed-reply-list-publications-unknown-member',
  'typed-reply-list-publications-trailing-bytes',
  'typed-reply-list-publications-wrong-role',
  'typed-reply-repo-receipt-duplicate-member',
  'typed-reply-repo-receipt-unknown-member',
  'typed-reply-repo-receipt-trailing-bytes',
  'typed-reply-repo-receipt-wrong-role',
  'typed-reply-access-tree-duplicate-member',
  'typed-reply-access-tree-unknown-member',
  'typed-reply-access-tree-trailing-bytes',
  'typed-reply-access-tree-wrong-role',
  'typed-reply-access-chmod-ack-duplicate-member',
  'typed-reply-access-chmod-ack-unknown-member',
  'typed-reply-access-chmod-ack-trailing-bytes',
  'typed-reply-access-chmod-ack-wrong-role',
  'typed-reply-access-chown-ack-duplicate-member',
  'typed-reply-access-chown-ack-unknown-member',
  'typed-reply-access-chown-ack-trailing-bytes',
  'typed-reply-access-chown-ack-wrong-role',
  'typed-reply-access-chgrp-ack-duplicate-member',
  'typed-reply-access-chgrp-ack-unknown-member',
  'typed-reply-access-chgrp-ack-trailing-bytes',
  'typed-reply-access-chgrp-ack-wrong-role',
  'typed-reply-backup-start-duplicate-member',
  'typed-reply-backup-start-unknown-member',
  'typed-reply-backup-start-trailing-bytes',
  'typed-reply-backup-start-wrong-role',
  'typed-reply-backup-status-duplicate-member',
  'typed-reply-backup-status-unknown-member',
  'typed-reply-backup-status-trailing-bytes',
  'typed-reply-backup-status-wrong-role',
  'typed-reply-backup-cancel-duplicate-member',
  'typed-reply-backup-cancel-unknown-member',
  'typed-reply-backup-cancel-trailing-bytes',
  'typed-reply-backup-cancel-wrong-role',
  'typed-reply-function-validator-receipt-duplicate-member',
  'typed-reply-function-validator-receipt-unknown-member',
  'typed-reply-function-validator-receipt-trailing-bytes',
  'typed-reply-function-validator-receipt-wrong-role',
  'typed-reply-buffer-config-duplicate-member',
  'typed-reply-buffer-config-unknown-member',
  'typed-reply-buffer-config-trailing-bytes',
  'typed-reply-buffer-config-wrong-role',
  'typed-reply-list-directory-duplicate-member',
  'typed-reply-list-directory-unknown-member',
  'typed-reply-list-directory-trailing-bytes',
  'typed-reply-list-directory-wrong-role',
] as const;

describe('frozen map-result service receipts: shared vectors', () => {
  it('takes the 68 shared rows by name', () => {
    expect(Object.keys(ACCEPT_EXPECTED).length).toBe(16);
    expect(REJECT_NAMES.length).toBe(52);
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
    expect(new Set([...Object.keys(ACCEPT_EXPECTED), ...REJECT_NAMES]).size).toBe(68);
  });

  it('decodes every accept row to its expected object and re-encodes byte for byte', () => {
    for (const [name, expected] of Object.entries(ACCEPT_EXPECTED)) {
      const row = vectorRow(name);
      expect(adapterRead(bytesOf(row.hex)), name).toEqual(expected);
      expect(adapterRoundTrip(bytesOf(row.hex)), name).toBe(row.hex);
    }
  });

  it('refuses every reject row with the exact shared refusal class', () => {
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
});
