/**
 * The `SchemaMigrationMetadata` adapter (round C4l, task #2030): the four
 * required identity members of a migration submission body
 * (`crates/query/shamir-query-types/src/admin/types/schema_migration/model/
 * metadata.rs`), pinned by the PLAN_SUBMISSION_NUMERIC golden of
 * `converted/admin_side/schema_migration_admin_op_tests.rs` (lines 335-345:
 * `84 00 a0 01 00 02 a0 03 01` — ids `0=id, 1=ordinal, 2=display_name,
 * 3=canonical_version`, all REQUIRED with `deny_unknown_fields`).
 *
 * The named-form TS value is the total object
 * `{ id, ordinal, display_name, canonical_version }` in declaration order.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { normalizeInt } from '../../../root/common.js';
import { type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';

const MEMBER_COUNT = 4;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `SchemaMigrationMetadata: ${message}`);
}

function readWireStructHeader(reader: StrictReader): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw decodeError('wire struct must be a keyed map, not a scalar');
    }
    throw error;
  }
}

function requireString(value: unknown, wire: string): string {
  if (typeof value !== 'string') throw new TypeError(`SchemaMigrationMetadata member "${wire}" requires a string`);
  return value;
}

function requireU64(value: unknown, wire: string): bigint {
  if (typeof value === 'number' && (!Number.isSafeInteger(value) || value < 0)) {
    throw new TypeError(`SchemaMigrationMetadata member "${wire}" requires a non-negative safe integer or bigint`);
  }
  if (typeof value !== 'number' && typeof value !== 'bigint') {
    throw new TypeError(`SchemaMigrationMetadata member "${wire}" requires a non-negative safe integer or bigint`);
  }
  const raw = typeof value === 'number' ? BigInt(value) : value;
  if (raw > 0xffff_ffff_ffff_ffffn) throw new TypeError(`SchemaMigrationMetadata member "${wire}" must fit an unsigned 64-bit integer`);
  return raw;
}

function requireU16(value: unknown, wire: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0 || value > 0xffff) {
    throw new TypeError(`SchemaMigrationMetadata member "${wire}" requires an unsigned 16-bit integer`);
  }
  return value;
}

export const SCHEMA_MIGRATION_METADATA_ADAPTER: WireDictAdapter = {
  typeName: 'SchemaMigrationMetadata',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('SchemaMigrationMetadata member id');
      // `deny_unknown_fields` (metadata.rs): an unknown member id is the
      // `decode` class; a repeated one is serde `duplicate_field`.
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= MEMBER_COUNT) {
        throw decodeError(`denies the unknown member id ${String(id)}`);
      }
      if (seen.has(id)) throw decodeError(`duplicate member id ${id}`);
      seen.add(id);
      if (id === 1) {
        values.set(id, normalizeInt(reader.readU64()));
      } else if (id === 3) {
        const value = reader.readU64();
        if (value > 0xffffn) throw decodeError(`canonical_version ${value} out of range for u16`);
        values.set(id, Number(value));
      } else {
        values.set(id, reader.readStr());
      }
    }
    if (seen.size < MEMBER_COUNT) {
      // Every member is required (no serde default): a hole is
      // `missing_field` — the `decode` class.
      throw decodeError('missing required member (id / ordinal / display_name / canonical_version)');
    }
    return {
      id: values.get(0),
      ordinal: values.get(1),
      display_name: values.get(2),
      canonical_version: values.get(3),
    };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('SchemaMigrationMetadata requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'id' && key !== 'ordinal' && key !== 'display_name' && key !== 'canonical_version') {
        throw new TypeError(`SchemaMigrationMetadata named-form value has undeclared field "${key}"`);
      }
    }
    if (record['id'] === undefined || record['ordinal'] === undefined || record['display_name'] === undefined || record['canonical_version'] === undefined) {
      throw new TypeError('SchemaMigrationMetadata requires every member (id, ordinal, display_name, canonical_version)');
    }
    const canonicalVersion = record['canonical_version'];
    if (typeof canonicalVersion !== 'number' || !Number.isSafeInteger(canonicalVersion) || canonicalVersion < 0 || canonicalVersion > 0xffff) {
      throw new TypeError('SchemaMigrationMetadata canonical_version requires an unsigned 16-bit integer');
    }
    writer.writeMapHeader(MEMBER_COUNT);
    writer.writeUnsigned(0);
    writer.writeStr(requireString(record['id'], 'id'));
    writer.writeUnsigned(1);
    writer.writeUnsigned(requireU64(record['ordinal'], 'ordinal'));
    writer.writeUnsigned(2);
    writer.writeStr(requireString(record['display_name'], 'display_name'));
    writer.writeUnsigned(3);
    writer.writeUnsigned(requireU16(canonicalVersion, 'canonical_version'));
  },
};
