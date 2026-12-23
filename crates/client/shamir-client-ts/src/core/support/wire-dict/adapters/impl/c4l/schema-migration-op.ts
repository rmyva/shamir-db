/**
 * The `SchemaMigrationOp` adapter (round C4l, task #2030): the adjacently
 * tagged operation enum of a migration body
 * (`crates/query/shamir-query-types/src/admin/types/schema_migration/model/
 * operation.rs` lines 15-35 — `tag = "operation"`, `content = "payload"`,
 * 19 newtype variants in declaration order 0..18), pinned by the five
 * complete numeric oracles of `converted/admin_side/schema_migration_op_
 * tests.rs` (`schema_migration_op_has_five_complete_numeric_and_named_
 * oracles` lines 331-435: DropFunction `81 0a 81 00 a1"f"`, RenameFunction
 * `81 0b 82 00 a1"f" 01 a1"g"`, AlterFunction `81 0d …`, RenameValidator
 * `81 10 …`, UnbindValidator `81 12 84 …`).
 *
 * Numeric wire rule: a newtype variant is the one-entry map
 * `{declarationIndex: <inner op struct>}`, the inner op riding the shared
 * slice codec (`CreateTableOp` … `UnbindValidatorOp` are generated
 * `SLICE_STRUCTS`); a bare id where a payload variant is declared is the
 * `invalid-shape` class and an unknown id `invalid-identifier`
 * (`schema_migration_op_has_manual_typed_error_cases` lines 438+).
 *
 * Named-form TS value: `{ operation: <variant wire name>, payload:
 * <inner op named object> }` — the Rust `{"operation": …, "payload": …}`
 * adjacent-tag pair (the `DropFunction` NAMED oracle bytes).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { readExternalEnum, type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

/** One declared newtype variant: declaration index → inner slice type. */
interface OpVariant {
  readonly index: number;
  readonly wire: string;
  readonly inner: string;
}

/** The 19 variants of operation.rs lines 16-34, in declaration order. */
const VARIANTS: readonly OpVariant[] = [
  { index: 0, wire: 'create_table', inner: 'CreateTableOp' },
  { index: 1, wire: 'drop_table', inner: 'DropTableOp' },
  { index: 2, wire: 'rename_table', inner: 'RenameTableOp' },
  { index: 3, wire: 'create_index', inner: 'CreateIndexOp' },
  { index: 4, wire: 'drop_index', inner: 'DropIndexOp' },
  { index: 5, wire: 'rename_index', inner: 'RenameIndexOp' },
  { index: 6, wire: 'set_table_schema', inner: 'SetTableSchemaOp' },
  { index: 7, wire: 'add_schema_rule', inner: 'AddSchemaRuleOp' },
  { index: 8, wire: 'remove_schema_rule', inner: 'RemoveSchemaRuleOp' },
  { index: 9, wire: 'create_function', inner: 'CreateFunctionOp' },
  { index: 10, wire: 'drop_function', inner: 'DropFunctionOp' },
  { index: 11, wire: 'rename_function', inner: 'RenameFunctionOp' },
  { index: 12, wire: 'check_function', inner: 'CheckFunctionOp' },
  { index: 13, wire: 'alter_function', inner: 'AlterFunctionOp' },
  { index: 14, wire: 'create_validator', inner: 'CreateValidatorOp' },
  { index: 15, wire: 'drop_validator', inner: 'DropValidatorOp' },
  { index: 16, wire: 'rename_validator', inner: 'RenameValidatorOp' },
  { index: 17, wire: 'bind_validator', inner: 'BindValidatorOp' },
  { index: 18, wire: 'unbind_validator', inner: 'UnbindValidatorOp' },
];

export interface SchemaMigrationOpValue {
  readonly operation: string;
  readonly payload: Record<string, unknown>;
}

export const SCHEMA_MIGRATION_OP_ADAPTER: WireDictAdapter = {
  typeName: 'SchemaMigrationOp',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'SchemaMigrationOp: nested slice depth budget exceeded');
    }
    const variants = VARIANTS.map((variant) => ({
      id: variant.index,
      unit: false as const,
      readPayload: (payloadReader: StrictReader) =>
        sliceCodec().read(payloadReader, variant.inner, budget - 1),
    }));
    const decoded = readExternalEnum(reader, variants, 'SchemaMigrationOp');
    const variant = VARIANTS.find((candidate) => candidate.index === decoded.id);
    if (variant === undefined) {
      throw new WireStrictError('decode', `SchemaMigrationOp variant id ${decoded.id} outside the declaration order`);
    }
    return { operation: variant.wire, payload: decoded.value ?? {} };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'SchemaMigrationOp: nested slice depth budget exceeded');
    }
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('SchemaMigrationOp requires an { operation, payload } named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'operation' && key !== 'payload') {
        throw new TypeError(`SchemaMigrationOp named-form value has undeclared field "${key}"`);
      }
    }
    const operation = record['operation'];
    if (typeof operation !== 'string') {
      throw new TypeError('SchemaMigrationOp requires the "operation" discriminator as a string');
    }
    const variant = VARIANTS.find((candidate) => candidate.wire === operation);
    if (variant === undefined) {
      throw new TypeError(`SchemaMigrationOp has no variant named "${operation}"`);
    }
    const payload = record['payload'];
    if (payload === undefined || payload === null || typeof payload !== 'object' || Array.isArray(payload)) {
      throw new TypeError(`SchemaMigrationOp variant "${operation}" requires a "payload" object`);
    }
    writer.writeMapHeader(1);
    writer.writeUnsigned(variant.index);
    sliceCodec().write(writer, variant.inner, payload, budget - 1);
  },
};
