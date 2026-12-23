/** Numeric WireCodec for the declaration-id-80 application-schema operation. */
import { WireStrictError } from '../../../primitives/errors.js';
import { type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { normalizeInt } from '../../../root/common.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

const VARIANTS = ['application_schema_status', 'application_schema_plan', 'apply_application_schema_migration'] as const;
type Variant = typeof VARIANTS[number];
const FIELDS: Readonly<Record<Variant, readonly string[]>> = {
  application_schema_status: ['protocol_version', 'target'],
  application_schema_plan: ['protocol_version', 'target', 'expected_predecessor', 'migrations'],
  apply_application_schema_migration: ['protocol_version', 'target', 'expected_predecessor', 'expected_fence_generation', 'migration'],
};
const TYPES: Readonly<Record<string, string>> = {
  target: 'SchemaMigrationTarget',
  expected_predecessor: 'SchemaMigrationPredecessor',
  migration: 'SchemaMigrationSubmission',
};
function fail(message: string): never { throw new WireStrictError('decode', `SchemaMigrationAdminOp: ${message}`); }
function object(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value) || value instanceof Uint8Array) throw new TypeError('SchemaMigrationAdminOp requires an operation object');
  return value as Record<string, unknown>;
}
function readU16(reader: StrictReader): number {
  const value = reader.readU64();
  if (value > 0xffffn) return fail(`protocol_version ${value} exceeds u16`);
  return Number(value);
}
function readPayload(reader: StrictReader, budget: number, variant: Variant): Record<string, unknown> {
  const fields = FIELDS[variant];
  const n = reader.readStructHeader();
  const seen = new Set<number>();
  const values: Record<string, unknown> = {};
  for (let i = 0; i < n; i += 1) {
    const id = reader.readIdentifier('SchemaMigrationAdminOp payload member id');
    if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= fields.length) fail(`unknown payload member id ${String(id)}`);
    if (seen.has(id)) fail(`duplicate payload member id ${id}`);
    seen.add(id);
    const key = fields[id]!;
    if (key === 'protocol_version') values[key] = readU16(reader);
    else if (key === 'expected_fence_generation') values[key] = normalizeInt(reader.readU64());
    else if (key === 'migrations') {
      const count = reader.readArrayHeader();
      const entries: unknown[] = [];
      for (let j = 0; j < count; j += 1) entries.push(sliceCodec().read(reader, 'SchemaMigrationSubmission', budget - 1));
      values[key] = entries;
    } else values[key] = sliceCodec().read(reader, TYPES[key]!, budget - 1);
  }
  if (seen.size !== fields.length) fail(`missing required ${variant} payload member`);
  return values;
}
function writePayload(writer: WireWriter, raw: unknown, budget: number, variant: Variant): void {
  const value = object(raw);
  const fields = FIELDS[variant];
  for (const key of Object.keys(value)) if (!fields.includes(key)) throw new TypeError(`SchemaMigrationAdminOp ${variant} has undeclared member "${key}"`);
  for (const key of fields) if (value[key] === undefined) throw new TypeError(`SchemaMigrationAdminOp ${variant} requires "${key}"`);
  writer.writeMapHeader(fields.length);
  for (let i = 0; i < fields.length; i += 1) {
    const key = fields[i]!;
    writer.writeUnsigned(i);
    const member = value[key];
    if (key === 'protocol_version') {
      if (typeof member !== 'number' || !Number.isInteger(member) || member < 0 || member > 0xffff) throw new TypeError('SchemaMigrationAdminOp protocol_version requires u16');
      writer.writeUnsigned(member);
    } else if (key === 'expected_fence_generation') writer.writeUnsigned(member as number | bigint);
    else if (key === 'migrations') {
      if (!Array.isArray(member)) throw new TypeError('SchemaMigrationAdminOp migrations requires an array');
      writer.writeArrayHeader(member.length);
      for (const item of member) sliceCodec().write(writer, 'SchemaMigrationSubmission', item, budget - 1);
    } else sliceCodec().write(writer, TYPES[key]!, member, budget - 1);
  }
}
export const SCHEMA_MIGRATION_ADMIN_OP_ADAPTER: WireDictAdapter = {
  typeName: 'SchemaMigrationAdminOp',
  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) return fail('nested slice depth budget exceeded');
    const count = reader.readMapHeader();
    if (count !== 1) throw new WireStrictError(count === 0 ? 'invalid-shape' : 'multiple-entries', 'SchemaMigrationAdminOp requires a one-entry enum map');
    const id = reader.readIdentifier('SchemaMigrationAdminOp variant id');
    if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= VARIANTS.length) throw new WireStrictError('invalid-identifier', 'SchemaMigrationAdminOp has unknown variant id');
    const operation = VARIANTS[id]!;
    return { variant: operation, ...readPayload(reader, budget, operation) };
  },
  write(writer: WireWriter, raw: unknown, budget: number): void {
    if (budget <= 0) throw new TypeError('SchemaMigrationAdminOp nested slice depth budget exceeded');
    const value = object(raw);
    const operation = value['variant'];
    if (typeof operation !== 'string' || !(VARIANTS as readonly string[]).includes(operation)) throw new TypeError('SchemaMigrationAdminOp requires a supported variant');
    writer.writeMapHeader(1);
    writer.writeUnsigned(VARIANTS.indexOf(operation as Variant));
    const payload: Record<string, unknown> = { ...value };
    delete payload['variant'];
    writePayload(writer, payload, budget, operation as Variant);
  },
};
