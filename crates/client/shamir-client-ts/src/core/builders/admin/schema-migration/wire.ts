/**
 * Application-schema migration wire builders — mirror of the Rust wire
 * constructors in
 * `crates/query/shamir-query-builder/src/wire/schema_migration/admin_op.rs`
 * plus the request constructors
 * (`SchemaMigrationStatusRequest`, `SchemaMigrationPlanRequest::from_bodies`,
 * `SchemaMigrationApplyRequest::from_body`,
 * `SchemaMigrationSubmission::new`).
 *
 * Each function returns the exact three-key wire map that Rust's
 * `BatchOp::ApplicationSchema` custom Serialize emits
 * (`crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs::`
 * `serialize_application_schema`):
 *
 *     { application_schema: true, operation: <snake_case arm>, payload: {…} }
 *
 * Serde layout mirrored precisely:
 *   - `protocol_version` is always `1`; no session-HMAC tag exists on this
 *     arm in Rust, so none is attached here.
 *   - `SchemaMigrationSubmission::new` copies `metadata`,
 *     `function_dependencies` and `operations` from the body; the
 *     `skip_serializing_if = "Vec::is_empty"` attribute means an EMPTY
 *     dependency list is OMITTED from the wire (not `[]`).
 *   - `migration_id: Option<String>` is `skip_serializing_if` — omitted when
 *     unset (a fresh set with no applied predecessor uses
 *     `migrationId: undefined`, ordinal `0` and 32 zero bytes only when the
 *     server's status reported exactly that predecessor).
 *   - 32-byte checksums travel as a fixed wire ARRAY of 32 numbers (serde's
 *     fixed-array encoding — NOT msgpack binary). A `Uint8Array` input is
 *     accepted and normalized to the array form.
 *   - Operation order inside a body is authored order; nothing is sorted.
 *
 * PLATFORM-AGNOSTIC.
 */

import type {
  ApplicationSchemaEntry,
  ChecksumRequest,
  SchemaMigrationAdminOp,
  SchemaMigrationApplyRequest,
  SchemaMigrationPlanRequest,
  SchemaMigrationPredecessor,
  SchemaMigrationStatusRequest,
  SchemaMigrationSubmission,
  SchemaMigrationTarget,
  U64,
} from '../../../types/schema/migration-protocol.js';
import type { SchemaMigrationBody } from '../../../types/schema/migration-body.js';
import { BRIDGE_HANDLERS } from '../../../support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { createTypeLowering } from '../../../support/wire-dict/adapters/impl/c4d/bridge/lower-schema.js';
import { MigrationDictionaries } from './canonical/dictionary.js';
import { MigrationFloat } from './model/float.js';

// ── Numeric IdPath lowering ─────────────────────────────────────────

/** One DDL path segment as the numeric wire accepts it: a FieldId integer. */
type WirePath = readonly (number | bigint)[];

/** Lower one authored path: string segments resolve through the pin. */
function lowerPath(
  path: readonly unknown[],
  repo: unknown,
  dictionaries: MigrationDictionaries,
): WirePath {
  const dictionary = dictionaries.forRepo(
    typeof repo === 'string' && repo.length > 0 ? repo : 'main',
  );
  return path.map((segment) =>
    typeof segment === 'string'
      ? dictionary.idOf(segment)
      : (segment as number | bigint),
  );
}

const lower = createTypeLowering(BRIDGE_HANDLERS);

/** A `default` literal; `MigrationFloat` keeps the float variant of an integral value. */
function lowerDefault(value: unknown): unknown {
  if (value instanceof MigrationFloat) return { variant: 'Float', value: value.value };
  if (Array.isArray(value)) return { variant: 'Array', value: value.map(lowerDefault) };
  return lower('FilterValue', value);
}

/** A `min` / `max` bound, under the same float rule. */
function lowerBound(value: unknown): unknown {
  return value instanceof MigrationFloat
    ? { variant: 'F64', '0': value.value }
    : lower('NumDto', value);
}

/** A `one_of` member; map keys are field names, written as their ids. */
function lowerMember(value: unknown, repo: unknown, dictionaries: MigrationDictionaries): unknown {
  if (Array.isArray(value)) return value.map((item) => lowerMember(item, repo, dictionaries));
  if (value instanceof MigrationFloat) return { f64: value.value };
  if (typeof value !== 'object' || value === null || value instanceof Uint8Array) return value;
  const entries = Object.entries(value).map(([name, member]) => ({
    key: lowerPath([name], repo, dictionaries)[0],
    value: lowerMember(member, repo, dictionaries),
  }));
  return { entries };
}

/**
 * Clone one field rule into the numeric form: field names become FieldIds and
 * literals take their wire variants. A migration submission is passed to the
 * codecs as is, so nothing later does this.
 */
function lowerRule(entry: unknown, repo: unknown, dictionaries: MigrationDictionaries): unknown {
  if (typeof entry !== 'object' || entry === null) return entry;
  const {
    default: fallback,
    one_of: members,
    min,
    max,
    ...rule
  } = entry as Record<string, unknown>;
  if (Array.isArray(rule['path'])) {
    rule['path'] = lowerPath(rule['path'] as readonly unknown[], repo, dictionaries);
  }
  const key = rule['foreign_key'] as Record<string, unknown> | undefined;
  if (typeof key?.['ref_field'] === 'string') {
    rule['foreign_key'] = { ...key, ref_field: lowerPath([key['ref_field']], repo, dictionaries) };
  }
  const out = lower('FieldRuleDto', rule) as Record<string, unknown>;
  if (fallback !== undefined) out['default'] = lowerDefault(fallback);
  if (members !== undefined) out['one_of'] = lowerMember(members, repo, dictionaries);
  if (min !== undefined) out['min'] = lowerBound(min);
  if (max !== undefined) out['max'] = lowerBound(max);
  return out;
}

/**
 * Clone one typed operation with its pinned DDL field names lowered to the
 * numeric FieldId form: `create_index.fields`/`include`,
 * `remove_schema_rule.path` and the field rules of `create_table`,
 * `add_schema_rule` and `set_table_schema` (`IdPath` on the Rust side,
 * `crates/query/shamir-query-types/src/admin/types/db/schema_ops.rs`);
 * every other member is copied verbatim.
 */
function lowerPinnedPaths(
  op: SchemaMigrationBody['operations'][number],
  dictionaries: MigrationDictionaries,
): SchemaMigrationBody['operations'][number] {
  const payload = { ...(op.payload as Record<string, unknown>) };
  const repo = payload['repo'];
  if (op.operation === 'create_index') {
    if (Array.isArray(payload['fields'])) {
      payload['fields'] = (payload['fields'] as unknown[]).map((path) =>
        lowerPath(path as readonly unknown[], repo, dictionaries),
      );
    }
    if (Array.isArray(payload['include'])) {
      payload['include'] = (payload['include'] as unknown[]).map((path) =>
        lowerPath(path as readonly unknown[], repo, dictionaries),
      );
    }
  } else if (op.operation === 'remove_schema_rule') {
    if (Array.isArray(payload['path'])) {
      payload['path'] = lowerPath(
        payload['path'] as readonly unknown[],
        repo,
        dictionaries,
      );
    }
  } else if (op.operation === 'add_schema_rule') {
    payload['rule'] = lowerRule(payload['rule'], repo, dictionaries);
  } else if (op.operation === 'set_table_schema' || op.operation === 'create_table') {
    if (Array.isArray(payload['schema'])) {
      payload['schema'] = (payload['schema'] as unknown[]).map((entry) =>
        lowerRule(entry, repo, dictionaries),
      );
    }
  } else {
    return op;
  }
  return { ...op, payload } as unknown as SchemaMigrationBody['operations'][number];
}

// ── Normalization helpers ───────────────────────────────────────────

/**
 * Normalize a checksum to the serde fixed-array wire form. `Uint8Array`
 * (the natural SHA-256 output) is copied element-wise into a plain number
 * array; an already-array checksum is validated byte-by-byte. A checksum
 * is always 32 bytes (SHA-256), each a value in 0..255.
 */
function checksumWire(checksum: ChecksumRequest | Uint8Array): number[] {
  const bytes = Array.from(checksum);
  if (bytes.length !== 32) {
    throw new TypeError(
      `checksum must be exactly 32 bytes (SHA-256), got ${bytes.length}`,
    );
  }
  for (const byte of bytes) {
    if (!Number.isInteger(byte) || byte < 0 || byte > 255) {
      throw new TypeError(`checksum byte out of range 0..255: ${String(byte)}`);
    }
  }
  return bytes;
}

/**
 * `SchemaMigrationSubmission::new`: body fields copied under serde names;
 * empty `function_dependencies` omitted (`skip_serializing_if`).
 */
export function schemaMigrationSubmission(
  body: SchemaMigrationBody,
  checksum: ChecksumRequest | Uint8Array,
  dictionaries?: MigrationDictionaries,
): SchemaMigrationSubmission {
  const { metadata, function_dependencies, operations } = body;
  const wire: SchemaMigrationSubmission = {
    metadata,
    // The numeric wire's DDL `IdPath` members (`CreateIndexOp.fields` /
    // `include`, `RemoveSchemaRuleOp.path`) carry UNSIGNED FIELD IDS — the
    // shared c4d `u64-array` terminal refuses a string segment. Authored
    // spellings resolve through the set's pinned repository dictionary —
    // the SAME pin the canonical checksum was computed over (fail closed
    // on an unpinned spelling, mirroring the canonical encoder).
    operations: dictionaries === undefined
      ? operations
      : operations.map((op) => lowerPinnedPaths(op, dictionaries)),
    checksum: checksumWire(checksum),
  };
  if (function_dependencies !== undefined && function_dependencies.length > 0) {
    wire.function_dependencies = function_dependencies;
  }
  return wire;
}

/** `SchemaMigrationPredecessor` wire form; `migration_id` omitted when unset. */
function predecessorWire(predecessor: SchemaMigrationPredecessor): SchemaMigrationPredecessor {
  const wire: SchemaMigrationPredecessor = {
    ordinal: predecessor.ordinal,
    checksum: checksumWire(predecessor.checksum),
  };
  if (predecessor.migration_id !== undefined) {
    wire.migration_id = predecessor.migration_id;
  }
  return wire;
}

/**
 * Wrap a typed tagged operation into the batch-entry wire map: the
 * `application_schema: true` discriminator is added on top of the exact
 * `{ operation, payload }` pair, so each operation keeps its own payload
 * type through the intersection.
 */
function entry(op: SchemaMigrationAdminOp): ApplicationSchemaEntry {
  return { application_schema: true, ...op };
}

// ── Builders (one per Rust wire constructor) ────────────────────────

/**
 * Read-only application-schema status for the database identified by
 * `database_identity` (design §5.2: requires `Read` on the database).
 * Mirrors `application_schema_status`.
 */
export function applicationSchemaStatus(target: SchemaMigrationTarget): ApplicationSchemaEntry {
  const payload: SchemaMigrationStatusRequest = {
    protocol_version: 1,
    target: { database_identity: target.database_identity },
  };
  return entry({ operation: 'application_schema_status', payload });
}

/**
 * Application-schema plan for the next ordinal: the server's cost/impact
 * estimate, never a write. `migrations` are the planned bodies with their
 * canonical SHA-256 checksums (contiguous ordinals from 1 — the server
 * re-validates the set). Mirrors `application_schema_plan` and
 * `SchemaMigrationPlanRequest::from_bodies`.
 */
export function applicationSchemaPlan(
  target: SchemaMigrationTarget,
  expectedPredecessor: SchemaMigrationPredecessor,
  migrations: readonly SchemaMigrationSubmission[],
): ApplicationSchemaEntry {
  const payload: SchemaMigrationPlanRequest = {
    protocol_version: 1,
    target: { database_identity: target.database_identity },
    expected_predecessor: predecessorWire(expectedPredecessor),
    migrations,
  };
  return entry({ operation: 'application_schema_plan', payload });
}

/**
 * Apply exactly ONE next migration: typed body + checksum, the expected
 * applied predecessor and the fence generation — both read from `status`
 * immediately before sending. Mirrors `apply_application_schema_migration`
 * and `SchemaMigrationApplyRequest::from_body`.
 */
export function applyApplicationSchemaMigration(
  target: SchemaMigrationTarget,
  expectedPredecessor: SchemaMigrationPredecessor,
  expectedFenceGeneration: U64,
  migration: SchemaMigrationSubmission,
): ApplicationSchemaEntry {
  const payload: SchemaMigrationApplyRequest = {
    protocol_version: 1,
    target: { database_identity: target.database_identity },
    expected_predecessor: predecessorWire(expectedPredecessor),
    expected_fence_generation: expectedFenceGeneration,
    migration,
  };
  return entry({ operation: 'apply_application_schema_migration', payload });
}
