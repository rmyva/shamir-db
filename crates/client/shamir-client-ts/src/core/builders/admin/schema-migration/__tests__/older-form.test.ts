/**
 * Migrations applied before field ids. The expected checksums are frozen: the
 * TypeScript encoder of commit 282c6e1d3^ (before the numeric field ids)
 * computed them.
 */

import { describe, it, expect } from 'vitest';

import '../../../../support/wire-dict/root/request.js';
import { REQUEST_DEPTH_BUDGET } from '../../../../support/wire-dict/primitives/slice-depth.js';
import { WireWriter } from '../../../../support/wire-dict/primitives/writer.js';
import { sliceCodec } from '../../../../support/wire-dict/adapters/slice-codec.js';
import { checksumWith } from '../canonical/body.js';
import { MigrationDictionaries, PinnedFieldDictionary } from '../canonical/dictionary.js';
import { ApplicationMigrationSet } from '../canonical/set.js';
import { ApplicationMigrationClient } from '../client/client.js';
import { compareMigrationStatus } from '../client/status.js';
import { migrationDdl, schemaMigration } from '../model/index.js';
import { schemaMigrationSubmission } from '../wire.js';
import type { SchemaMigrationStatusResult } from '../../../../types/schema/migration-protocol.js';

const OLD_CHECKSUM = 'a671f820c031275b4165bf728d36ca72741661db6ec7f0185efa05a7fd4bde28';

const NAMES = ['parent_id', 'code', 'state', 'extra', 'id', 'a', 'b'];

function dictionaries(): MigrationDictionaries {
  return new MigrationDictionaries().pin(
    'main',
    PinnedFieldDictionary.fromPairs(NAMES.map((name, index) => [index + 1, name] as const)),
  );
}

/** The unchanged migration file of that time; `parent` varies the body. */
function oldBody(parent = 'old_parent') {
  return schemaMigration('old-001', 1n, 'old defaults', [
    migrationDdl.createTable('old_child', {
      schema: [
        {
          path: ['parent_id'],
          type: 'int',
          foreign_key: { ref_table: parent, ref_field: 'id', on_delete: 'cascade' },
        },
        { path: ['code'], type: 'string', unique: true },
        { path: ['state'], type: 'string', one_of: ['open', 'closed'], default: 'open' },
        { path: ['extra'], type: 'map', one_of: [{ b: 1, a: [true] }] },
      ],
    }),
  ]);
}

const hex = (bytes: Uint8Array): string => Buffer.from(bytes).toString('hex');

function appliedStatus(): SchemaMigrationStatusResult {
  const checksum = Uint8Array.from(Buffer.from(OLD_CHECKSUM, 'hex'));
  return {
    protocol_version: 1,
    target: { database_identity: 'db' },
    last_applied_id: 'old-001',
    last_applied_ordinal: 1,
    last_applied_checksum: checksum,
    checksum_validation: 'valid',
    fence_generation: 2,
    applied: [{ id: 'old-001', ordinal: 1, checksum }],
  } as unknown as SchemaMigrationStatusResult;
}

describe('a migration applied before field ids', () => {
  it('keeps the checksum of that time and matches the journal', () => {
    const set = new ApplicationMigrationSet([oldBody()], dictionaries());
    expect(hex(set.entries[0]!.checksum)).toBe(OLD_CHECKSUM);
    expect(compareMigrationStatus(appliedStatus(), set).coverage.kind).toBe('verified');
  });

  it('is drift when the body really differs', () => {
    const set = new ApplicationMigrationSet([oldBody('other')], dictionaries());
    expect(compareMigrationStatus(appliedStatus(), set).coverage.kind).toBe('drift');
  });

  it('is never applicable as a new migration', () => {
    const set = new ApplicationMigrationSet([oldBody()], dictionaries());
    expect(() => set.requireApplicable(1n)).toThrow(/not admitted/);
    expect(() => checksumWith(oldBody(), dictionaries())).toThrow(/not admitted/);
  });

  it('is refused by applyNext before any apply send', async () => {
    let sends = 0;
    const empty = {
      protocol_version: 1,
      target: { database_identity: '1111111111111111' },
      last_applied_ordinal: 0,
      checksum_validation: 'not_checked',
      fence_generation: 0,
      applied: [],
    };
    const transport = {
      execute: async () => {
        sends += 1;
        return { results: { application_schema_status: { records: [empty] } } };
      },
    };
    const set = new ApplicationMigrationSet([oldBody()], dictionaries());
    const migrations = new ApplicationMigrationClient(
      transport as never,
      { database_identity: '1111111111111111' },
      set,
    );
    await expect(migrations.applyNext('db')).rejects.toThrow(/not admitted/);
    expect(sends).toBe(1);
  });

  it('is submitted with every field name lowered to its id', () => {
    const submission = schemaMigrationSubmission(oldBody(), new Uint8Array(32), dictionaries());
    const op = submission.operations[0] as unknown as {
      payload: { schema: Record<string, unknown>[] };
    };
    const [parent, , state] = op.payload.schema;
    expect(parent!['path']).toEqual([1n]);
    expect((parent!['foreign_key'] as Record<string, unknown>)['ref_field']).toEqual([5n]);
    expect(state!['default']).toEqual({ variant: 'String', value: 'open' });
    const writer = new WireWriter();
    sliceCodec().write(writer, 'SchemaMigrationOp', submission.operations[0], REQUEST_DEPTH_BUDGET);
    expect(writer.finish().length).toBeGreaterThan(0);
  });

  it('writes a one_of map as the server reads it: keyed by field id', () => {
    const [op] = schemaMigrationSubmission(oldBody(), new Uint8Array(32), dictionaries()).operations;
    const writer = new WireWriter();
    sliceCodec().write(writer, 'SchemaMigrationOp', op, REQUEST_DEPTH_BUDGET);
    // `{b: 1, a: [true]}` as a `DVal` map: BIN field keys b = 7 and a = 6.
    expect(hex(writer.finish())).toContain('82c4010701c4010691c3');
  });
});
