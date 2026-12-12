/**
 * The `SchemaMigrationFunctionDependencies` adapter (round C4l, task
 * #2030): the two required members of one function dependency row
 * (`crates/query/shamir-query-types/src/admin/types/schema_migration/model/
 * body.rs`), pinned by the populated plan goldens of
 * `converted/admin_side/schema_migration_admin_op_tests.rs` — the member
 * rides the submission's `function_dependencies` Vec (member id 1, skipped
 * when empty with the id-1 hole retained, `schema_migration_plan_populated_
 * rejects_malformed_frames` lines 434+).
 *
 * Numeric wire rule: `0=function` (String) and `1=depends_on`
 * (`Vec<String>`), both REQUIRED, `deny_unknown_fields`.
 *
 * Named-form TS value: `{ function, depends_on }`.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';

const MEMBER_COUNT = 2;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `SchemaMigrationFunctionDependencies: ${message}`);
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

function requireStringArray(value: unknown, wire: string): readonly string[] {
  if (!Array.isArray(value) || value.some((item) => typeof item !== 'string')) {
    throw new TypeError(`SchemaMigrationFunctionDependencies member "${wire}" requires an array of strings`);
  }
  return value;
}

export const SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER: WireDictAdapter = {
  typeName: 'SchemaMigrationFunctionDependencies',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('SchemaMigrationFunctionDependencies member id');
      // `deny_unknown_fields` (body.rs): an unknown member id is the
      // `decode` class; a repeated one is serde `duplicate_field`.
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= MEMBER_COUNT) {
        throw decodeError(`denies the unknown member id ${String(id)}`);
      }
      if (seen.has(id)) throw decodeError(`duplicate member id ${id}`);
      seen.add(id);
      if (id === 0) {
        values.set(id, reader.readStr());
      } else {
        const n = reader.readArrayHeader();
        const items: string[] = [];
        for (let i = 0; i < n; i += 1) items.push(reader.readStr());
        values.set(id, items);
      }
    }
    if (seen.size < MEMBER_COUNT) {
      // Both members are required (no serde default): a hole is
      // `missing_field` — the `decode` class.
      throw decodeError('missing required member (function / depends_on)');
    }
    return { function: values.get(0), depends_on: values.get(1) };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('SchemaMigrationFunctionDependencies requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'function' && key !== 'depends_on') {
        throw new TypeError(`SchemaMigrationFunctionDependencies named-form value has undeclared field "${key}"`);
      }
    }
    const fn = record['function'];
    if (fn === undefined) throw new TypeError('SchemaMigrationFunctionDependencies requires "function"');
    if (typeof fn !== 'string') throw new TypeError('SchemaMigrationFunctionDependencies function requires a string');
    const dependsOn = record['depends_on'];
    if (dependsOn === undefined) throw new TypeError('SchemaMigrationFunctionDependencies requires "depends_on"');
    const items = requireStringArray(dependsOn, 'depends_on');
    writer.writeMapHeader(MEMBER_COUNT);
    writer.writeUnsigned(0);
    writer.writeStr(fn);
    writer.writeUnsigned(1);
    writer.writeArrayHeader(items.length);
    for (const item of items) writer.writeStr(item);
  },
};
