/**
 * The `SchemaMigrationSubmission` adapter (round C4l, task #2030): the
 * typed body plus its server-recomputed digest
 * (`crates/query/shamir-query-types/src/admin/types/schema_migration/
 * protocol/request.rs` lines 27-35), pinned by the PLAN_SUBMISSION_NUMERIC
 * and PLAN_POPULATED_NUMERIC goldens of `converted/admin_side/
 * schema_migration_admin_op_tests.rs` (lines 313-345: `83 00 <metadata 84 …>
 * 02 91 81 0a 81 00 a1"f" 03 dc 00 20 <32 bytes>`).
 *
 * Numeric wire rule — member ids of the declaration order
 * `0=metadata, 1=function_dependencies, 2=operations, 3=checksum`:
 * - `metadata` → the `SchemaMigrationMetadata` adapter (required);
 * - `function_dependencies` carries `default +
 *   skip_serializing_if = "Vec::is_empty"`: skipped when empty on encode
 *   (the golden keeps the id-1 hole), decoded as `[]` when absent; every
 *   element rides the `SchemaMigrationFunctionDependencies` adapter;
 * - `operations` (Vec<SchemaMigrationOp>) has NO serde default: required,
 *   every element riding the `SchemaMigrationOp` adapter;
 * - `checksum` (`[u8; 32]`) is required: the fixed `dc 00 20` array16 form
 *   of 32 unsigned bytes (the `SchemaMigrationPredecessor` checksum rule);
 * - `deny_unknown_fields`: an unknown member id is the `decode` class.
 *
 * Named-form TS value: `{ metadata, function_dependencies, operations,
 * checksum }` with the checksum as a 32-byte `Uint8Array`.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

const MEMBER_COUNT = 4;
const CHECKSUM_LEN = 32;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `SchemaMigrationSubmission: ${message}`);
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

/** Read the required `[u8; 32]` checksum (array16 of 32 unsigned bytes). */
function readChecksum(reader: StrictReader): Uint8Array {
  const count = reader.readArrayHeader();
  if (count !== CHECKSUM_LEN) {
    throw decodeError(`checksum must carry exactly ${CHECKSUM_LEN} bytes, got ${count}`);
  }
  const out = new Uint8Array(CHECKSUM_LEN);
  for (let i = 0; i < CHECKSUM_LEN; i += 1) {
    const byte = reader.readU64();
    if (byte < 0n || byte > 0xffn) throw decodeError(`checksum byte ${i} out of the unsigned byte range`);
    out[i] = Number(byte);
  }
  return out;
}

function requireChecksum(raw: unknown): Uint8Array {
  if (!(raw instanceof Uint8Array) || raw.length !== CHECKSUM_LEN) {
    throw new TypeError(`SchemaMigrationSubmission checksum requires a ${CHECKSUM_LEN}-byte Uint8Array`);
  }
  return raw;
}

export const SCHEMA_MIGRATION_SUBMISSION_ADAPTER: WireDictAdapter = {
  typeName: 'SchemaMigrationSubmission',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    let requiredSeen = 0;
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('SchemaMigrationSubmission member id');
      // `deny_unknown_fields` (request.rs line 28): an unknown member id is
      // the `decode` class; a repeated one is serde `duplicate_field`.
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= MEMBER_COUNT) {
        throw decodeError(`denies the unknown member id ${String(id)}`);
      }
      if (seen.has(id)) throw decodeError(`duplicate member id ${id}`);
      seen.add(id);
      if (id === 0 || id === 2 || id === 3) requiredSeen += 1;
      if (id === 0) {
        values.set(id, sliceCodec().read(reader, 'SchemaMigrationMetadata', budget));
      } else if (id === 1) {
        const n = reader.readArrayHeader();
        const items: unknown[] = [];
        for (let i = 0; i < n; i += 1) items.push(sliceCodec().read(reader, 'SchemaMigrationFunctionDependencies', budget));
        values.set(id, items);
      } else if (id === 2) {
        const n = reader.readArrayHeader();
        const items: unknown[] = [];
        for (let i = 0; i < n; i += 1) items.push(sliceCodec().read(reader, 'SchemaMigrationOp', budget));
        values.set(id, items);
      } else {
        values.set(id, readChecksum(reader));
      }
    }
    if (requiredSeen < 3) {
      // `metadata` / `operations` / `checksum` carry no serde default: a
      // hole is `missing_field` — the `decode` class.
      throw decodeError('missing required member (metadata / operations / checksum)');
    }
    return {
      metadata: values.get(0),
      function_dependencies: values.get(1) ?? [],
      operations: values.get(2),
      checksum: values.get(3),
    };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('SchemaMigrationSubmission requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'metadata' && key !== 'function_dependencies' && key !== 'operations' && key !== 'checksum') {
        throw new TypeError(`SchemaMigrationSubmission named-form value has undeclared field "${key}"`);
      }
    }
    const metadata = record['metadata'];
    if (metadata === undefined) throw new TypeError('SchemaMigrationSubmission named-form value requires "metadata"');
    const operations = record['operations'];
    if (operations === undefined) throw new TypeError('SchemaMigrationSubmission named-form value requires "operations"');
    if (!Array.isArray(operations)) throw new TypeError('SchemaMigrationSubmission operations requires an array');
    const checksum = requireChecksum(record['checksum']);
    const dependencies = record['function_dependencies'] ?? [];
    if (!Array.isArray(dependencies)) {
      throw new TypeError('SchemaMigrationSubmission function_dependencies requires an array');
    }
    // The plain `Serialize` derive: ids 0, 2, 3 are ALWAYS written; id 1
    // skips an empty Vec (the golden id-1 hole).
    let emitted = 3;
    if (dependencies.length > 0) emitted += 1;
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(0);
    sliceCodec().write(writer, 'SchemaMigrationMetadata', metadata, budget);
    if (dependencies.length > 0) {
      writer.writeUnsigned(1);
      writer.writeArrayHeader(dependencies.length);
      for (const item of dependencies) {
        sliceCodec().write(writer, 'SchemaMigrationFunctionDependencies', item, budget);
      }
    }
    writer.writeUnsigned(2);
    writer.writeArrayHeader(operations.length);
    for (const item of operations) {
      sliceCodec().write(writer, 'SchemaMigrationOp', item, budget);
    }
    writer.writeUnsigned(3);
    writer.writeArrayHeader(CHECKSUM_LEN);
    for (const byte of checksum) writer.writeUnsigned(byte);
  },
};
