/**
 * Round C4l: the SchemaMigration* adapter byte oracles — the exact literals
 * of `converted/admin_side/schema_migration_admin_op_tests.rs`
 * (PLAN_SUBMISSION_NUMERIC lines 336-345, the metadata map inside it, the
 * populated-plan frame portion lines 313-333, the DropFunction op frame of
 * `schema_migration_op_tests.rs` lines 347, the typed rejects of
 * `schema_migration_plan_populated_rejects_malformed_frames` lines 434+)
 * and `converted/admin_side/schema_migration_op_tests.rs`
 * (`schema_migration_op_has_five_complete_numeric_and_named_oracles`
 * lines 331-435). Each pin breaks when the pinned behavior changes: a
 * changed declaration index or member id changes the frame bytes; a
 * weakened refusal makes the reject cases throw.
 */

import { describe, expect, it } from 'vitest';

import { getAdapter } from '../../registry.js';
import { SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER } from '../../impl/c4l/schema-migration-function-dependencies.js';
import { SCHEMA_MIGRATION_METADATA_ADAPTER } from '../../impl/c4l/schema-migration-metadata.js';
import { SCHEMA_MIGRATION_OP_ADAPTER } from '../../impl/c4l/schema-migration-op.js';
import { SCHEMA_MIGRATION_SUBMISSION_ADAPTER } from '../../impl/c4l/schema-migration-submission.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { SLICE_CODEC } from '../../../root/nested.js';

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

function decodeWith(
  adapter: { read: (reader: StrictReader, budget: number) => unknown },
  hex: string,
  budget = 5,
): unknown {
  return adapter.read(new StrictReader(bytesOf(hex)), budget);
}

function encodeWith(adapter: { write: (writer: WireWriter, value: unknown, budget: number) => void }, value: unknown, budget = 5): string {
  const writer = new WireWriter();
  adapter.write(writer, value, budget);
  return hexOf(writer.finish());
}

function expectRejected(adapter: { read: (reader: StrictReader, budget: number) => unknown }, hex: string, kind: WireStrictError['kind']): void {
  try {
    decodeWith(adapter, hex);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe(kind);
  }
}

const ZERO32 = '00'.repeat(32);
/** PLAN_SUBMISSION_NUMERIC (lines 336-345): 55 bytes. */
const PLAN_SUBMISSION_NUMERIC =
  '8300' + '8400a001000' + '2a00301' + '02' + '91' + '810a810' + '0a166' + '03dc0020' + ZERO32;
/** The DropFunction op frame of schema_migration_op_tests.rs line 347. */
const DROP_FUNCTION_OP = '810a810' + '0a166';
/** The five complete op oracles (schema_migration_op_tests.rs 336-434). */
const OP_GOLDENS: readonly (readonly [string, Record<string, unknown>])[] = [
  ['810a8100a166', { operation: 'drop_function', payload: { drop_function: 'f', if_exists: false, hmac: null } }],
  ['810b8200a166' + '01a167', { operation: 'rename_function', payload: { rename_function: 'f', to: 'g' } }],
  ['810d8200a166' + '01a16e', { operation: 'alter_function', payload: { alter_function: 'f', optimize: 'n' } }],
  ['81108200a176' + '01a177', { operation: 'rename_validator', payload: { rename_validator: 'v', to: 'w' } }],
  ['81128400a17601a16402a17203a174', { operation: 'unbind_validator', payload: { unbind_validator: 'v', db: 'd', repo: 'r', table: 't' } }],
];

describe('SchemaMigration* adapters (round C4l)', () => {
  it('all five adapters are registered closed under their generated names', () => {
    expect(getAdapter('SchemaMigrationSubmission')).toBe(SCHEMA_MIGRATION_SUBMISSION_ADAPTER);
    expect(getAdapter('SchemaMigrationMetadata')).toBe(SCHEMA_MIGRATION_METADATA_ADAPTER);
    expect(getAdapter('SchemaMigrationFunctionDependencies')).toBe(SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER);
    expect(getAdapter('SchemaMigrationOp')).toBe(SCHEMA_MIGRATION_OP_ADAPTER);
    expect(SLICE_CODEC.owns('SchemaMigrationSubmission')).toBe(true);
    expect(SLICE_CODEC.owns('SchemaMigrationOp')).toBe(true);
  });

  it('pins the metadata map of the populated plan (ids 0..3, all required)', () => {
    // The golden metadata map inside PLAN_SUBMISSION_NUMERIC:
    // {0: "", 1: 0, 2: "", 3: 1}.
    const metadata = { id: '', ordinal: 0, display_name: '', canonical_version: 1 };
    const hex = '8400a001000' + '2a00301';
    expect(encodeWith(SCHEMA_MIGRATION_METADATA_ADAPTER, metadata)).toBe(hex);
    expect(decodeWith(SCHEMA_MIGRATION_METADATA_ADAPTER, hex)).toEqual(metadata);
    // A hole is missing_field (all four members are required).
    expectRejected(SCHEMA_MIGRATION_METADATA_ADAPTER, '8300a001000' + '2a00301', 'decode');
    // deny_unknown_fields: unknown id 4 is the decode class.
    expectRejected(SCHEMA_MIGRATION_METADATA_ADAPTER, '8500a001000' + '2a003010' + '4c0', 'decode');
    // canonical_version is u16; the shortest frame for 65536 (u16-max + 1,
    // one past `0xffff`) is `ce 00 01 00 00`. (`cd 01 00` is uint16 256 —
    // VALID, in range — the old literal did not test the overflow at all.)
    expectRejected(SCHEMA_MIGRATION_METADATA_ADAPTER, '8400a001000' + '2a003ce010000', 'decode');
  });

  it('pins the 55-byte PLAN_SUBMISSION golden end to end', () => {
    expect(bytesOf(PLAN_SUBMISSION_NUMERIC).length).toBe(55);
    const submission = {
      metadata: { id: '', ordinal: 0, display_name: '', canonical_version: 1 },
      function_dependencies: [],
      operations: [{ operation: 'drop_function', payload: { drop_function: 'f', if_exists: false, hmac: null } }],
      checksum: new Uint8Array(32),
    };
    // Write-direction oracle: the named submission encodes to the exact
    // 55-byte golden (metadata pair 10 + operations pair 8 + checksum 36).
    expect(encodeWith(SCHEMA_MIGRATION_SUBMISSION_ADAPTER, submission)).toBe(PLAN_SUBMISSION_NUMERIC);
    // Read-direction oracle: decode → the same named value → re-encode.
    const decoded = decodeWith(SCHEMA_MIGRATION_SUBMISSION_ADAPTER, PLAN_SUBMISSION_NUMERIC);
    expect(decoded).toEqual(submission);
    expect(encodeWith(SCHEMA_MIGRATION_SUBMISSION_ADAPTER, decoded)).toBe(PLAN_SUBMISSION_NUMERIC);
    // The op frame inside the golden is the DropFunction oracle byte set.
    expect(encodeWith(SCHEMA_MIGRATION_OP_ADAPTER, submission.operations[0])).toBe(DROP_FUNCTION_OP);
  });

  it('pins all five complete SchemaMigrationOp oracles both directions', () => {
    for (const [hex, value] of OP_GOLDENS) {
      expect(encodeWith(SCHEMA_MIGRATION_OP_ADAPTER, value), hex).toBe(hex);
      expect(decodeWith(SCHEMA_MIGRATION_OP_ADAPTER, hex), hex).toEqual(value);
    }
    // Declaration-order drift oracle: DropFunction is id 10, UnbindValidator
    // is id 18 — swapping any two indexes changes these bytes.
    expect(OP_GOLDENS[0]![0].slice(0, 4)).toBe('810a');
    expect(OP_GOLDENS[4]![0].slice(0, 4)).toBe('8112');
  });

  it('rejects malformed op frames with the typed classes', () => {
    // schema_migration_op_tests.rs 438+: a bare payload id is invalid-shape,
    // an unknown id invalid-identifier, a scalar/array enum site invalid-shape.
    expectRejected(SCHEMA_MIGRATION_OP_ADAPTER, '0a', 'invalid-shape');
    expectRejected(SCHEMA_MIGRATION_OP_ADAPTER, 'd000', 'invalid-identifier');
    expectRejected(SCHEMA_MIGRATION_OP_ADAPTER, '80', 'invalid-shape');
    expectRejected(SCHEMA_MIGRATION_OP_ADAPTER, 'c0', 'invalid-shape');
    expectRejected(SCHEMA_MIGRATION_OP_ADAPTER, '90', 'invalid-shape');
    // A two-entry map is multiple-entries.
    expectRejected(SCHEMA_MIGRATION_OP_ADAPTER, '820a810' + '0a1660bc0', 'multiple-entries');
    // A wrong payload member type is decode (DropFunction {0: nil}).
    expectRejected(SCHEMA_MIGRATION_OP_ADAPTER, '810a810' + '0c0', 'decode');
    // A writer-side unknown variant name is a TypeError.
    expect(() => SCHEMA_MIGRATION_OP_ADAPTER.write(new WireWriter(), { operation: 'nope', payload: {} }, 5)).toThrowError(TypeError);
    expect(() => SCHEMA_MIGRATION_OP_ADAPTER.write(new WireWriter(), { operation: 'drop_function' }, 5)).toThrowError(TypeError);
  });

  it('rejects malformed submissions with the typed classes', () => {
    // Missing required `operations` (id 2) / `checksum` (id 3) — only the
    // metadata pair present.
    expectRejected(SCHEMA_MIGRATION_SUBMISSION_ADAPTER, '83008400a001000' + '2a00301', 'decode');
    // A scalar where the submission map lives is decode.
    expectRejected(SCHEMA_MIGRATION_SUBMISSION_ADAPTER, '07', 'decode');
    // A positional array is positional-struct.
    expectRejected(SCHEMA_MIGRATION_SUBMISSION_ADAPTER, '948400a001000' + '2a00301', 'positional-struct');
    // deny_unknown_fields: unknown id 4 is decode.
    const extra = '84' + '00' + '8400a0010002a00301' + '02' + '91' + '8100a166' + '03dc0020' + ZERO32 + '04c0';
    expectRejected(SCHEMA_MIGRATION_SUBMISSION_ADAPTER, extra, 'decode');
    // A wrong checksum length is decode.
    expectRejected(
      SCHEMA_MIGRATION_SUBMISSION_ADAPTER,
      '84' + '00' + '8400a0010002a00301' + '02' + '91' + '8100a166' + '03dc0004' + '00000000',
      'decode',
    );
    // A function-dependencies element that is a scalar, not a dependency map.
    expectRejected(
      SCHEMA_MIGRATION_SUBMISSION_ADAPTER,
      '84' + '00' + '8400a0010002a00301' + '01' + '91' + '01' + '02' + '91' + '8100a166' + '03dc0020' + ZERO32,
      'decode',
    );
  });

  it('round trips the populated function-dependencies row through the slice codec', () => {
    const row = { function: 'f', depends_on: ['g', 'h'] };
    // fixmap2: 00 a1"f" 01 92 a1"g" a1"h".
    const hex = '820' + '0a166019' + '2a167a168';
    expect(encodeWith(SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER, row)).toBe(hex);
    expect(decodeWith(SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER, hex)).toEqual(row);
    expect(() =>
      SCHEMA_MIGRATION_FUNCTION_DEPENDENCIES_ADAPTER.write(new WireWriter(), { function: 'f' }, 5),
    ).toThrowError(TypeError);
  });
});
