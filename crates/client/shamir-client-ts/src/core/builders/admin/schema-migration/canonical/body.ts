/**
 * Whole-body canonical bytes and SHA-256 checksum for the schema-migration
 * canonical format v1 — TypeScript mirror of
 * `crates/query/shamir-query-types/src/admin/types/schema_migration/canonical/body.rs`
 * (`canonical_body` / `canonical_body_checksum`).
 *
 * Body field order: `id:string`, `ordinal:u64`, `display_name:string`,
 * function dependencies, operations. Dependency rows are sorted by function
 * UTF-8 BYTES (never JS string order); each dependency-name list is sorted
 * likewise. Operations retain authored order and are encoded as
 * `u32 length || operation bytes`. The checksum is
 * `SHA-256(DOMAIN || canonical_version:u16be || canonical_body)` with
 * `DOMAIN = b"shamir-db schema migration\0"` — byte-for-byte what the Rust
 * client and the server compute.
 *
 * All failures (validation, unknown version, unencodable value) are typed
 * `MigrationError('canonical', …)`.
 *
 * PLATFORM-AGNOSTIC.
 */

import { sha256 } from '@noble/hashes/sha256';
import type { SchemaMigrationBody } from '../../../../types/schema/migration-body.js';
import { MigrationError } from '../client/error.js';
import { validateMigrationBody } from '../model/index.js';
import { Encoder, compareUtf8, concatBytes } from './encoder.js';
import { MigrationDictionaries } from './dictionary.js';
import { encodeMigrationOperation } from './operations.js';
import type { RuleForm } from './rules.js';

const utf8 = new TextEncoder();
const DOMAIN = utf8.encode('shamir-db schema migration\0');

function fail(message: string): never {
  throw new MigrationError('canonical', message);
}

/**
 * Canonical bytes of one validated migration body (format v1) WITHOUT pinned
 * dictionaries: every DDL field-path operation refuses closed (FK1 §11).
 */
export function canonicalMigrationBody(body: SchemaMigrationBody): Uint8Array {
  return canonicalMigrationBodyWith(body, new MigrationDictionaries());
}

/**
 * Canonical bytes with each operation's pinned repository dictionary; DDL
 * field-path segments are verified against their repo's pin before they
 * enter the bytes (mirror of Rust `canonical_body_with`).
 */
export function canonicalMigrationBodyWith(
  body: SchemaMigrationBody,
  dictionaries: MigrationDictionaries,
): Uint8Array {
  return bodyBytes(body, dictionaries, 'current');
}

function bodyBytes(
  body: SchemaMigrationBody,
  dictionaries: MigrationDictionaries,
  form: RuleForm,
): Uint8Array {
  if (body.metadata.canonical_version !== 1) {
    fail(
      `unknown schema migration canonical version ${String(body.metadata.canonical_version)}`,
    );
  }
  try {
    validateMigrationBody(body);
  } catch (error) {
    fail(`invalid schema migration body: ${(error as Error).message}`);
  }
  const e = new Encoder();
  try {
    e.str(body.metadata.id);
    e.u64(body.metadata.ordinal);
    e.str(body.metadata.display_name);
    const dependencies = [...(body.function_dependencies ?? [])].sort((a, b) =>
      compareUtf8(a.function, b.function),
    );
    e.count(dependencies.length);
    for (const dependency of dependencies) {
      e.str(dependency.function);
      const names = [...dependency.depends_on].sort(compareUtf8);
      e.count(names.length);
      for (const name of names) e.str(name);
    }
    e.count(body.operations.length);
    for (const operation of body.operations) {
      e.bytes(encodeMigrationOperation(operation, dictionaries, form));
    }
  } catch (error) {
    fail(`schema migration canonical encoding failed: ${(error as Error).message}`);
  }
  return e.finish();
}

/**
 * SHA-256 checksum WITHOUT pinned dictionaries: DDL field paths refuse closed.
 */
export function migrationBodyChecksum(body: SchemaMigrationBody): Uint8Array {
  return migrationBodyChecksumWith(body, new MigrationDictionaries());
}

/** SHA-256 checksum over each operation's pinned repository dictionary. */
export function migrationBodyChecksumWith(
  body: SchemaMigrationBody,
  dictionaries: MigrationDictionaries,
): Uint8Array {
  return digest(body, canonicalMigrationBodyWith(body, dictionaries));
}

function digest(body: SchemaMigrationBody, canonical: Uint8Array): Uint8Array {
  const view = new DataView(new ArrayBuffer(2));
  view.setUint16(0, body.metadata.canonical_version, false);
  return sha256(concatBytes([DOMAIN, new Uint8Array(view.buffer.slice(0)), canonical]));
}

/**
 * Whether a rule of the body carries `one_of`, `foreign_key` or `unique`: such
 * a migration was applied before field ids and cannot be applied anew.
 */
export function hasConstraintsWithoutCurrentForm(body: SchemaMigrationBody): boolean {
  return body.operations.some((op) => {
    const rules =
      op.operation === 'create_table'
        ? (op.payload.schema ?? [])
        : op.operation === 'set_table_schema'
          ? op.payload.schema
          : op.operation === 'add_schema_rule'
            ? [op.payload.rule]
            : [];
    return rules.some(
      (rule) =>
        rule.one_of !== undefined || rule.foreign_key !== undefined || rule.unique !== undefined,
    );
  });
}

/**
 * The checksum under which a journal may know a recorded body: the current
 * form, or the older one for a body the current form refuses.
 */
export function journaledBodyChecksumWith(
  body: SchemaMigrationBody,
  dictionaries: MigrationDictionaries,
): Uint8Array {
  return hasConstraintsWithoutCurrentForm(body)
    ? digest(body, bodyBytes(body, dictionaries, 'before_field_ids'))
    : migrationBodyChecksumWith(body, dictionaries);
}

/** Aliases matching the Rust names (`canonical_body` / `canonical_body_checksum`). */
export const canonicalBody = canonicalMigrationBody;
export const checksum = migrationBodyChecksum;
export const canonicalBodyWith = canonicalMigrationBodyWith;
export const checksumWith = migrationBodyChecksumWith;
