/**
 * Round C2 acceptance item 4: the terminal-only payload variants of the two
 * roots, driven by the GENERATED field tables (`DB_REQUEST_PAYLOAD_FIELDS`,
 * `DB_RESPONSE_PAYLOAD_FIELDS`).
 *
 * Every new shared `root` accept vector decodes to its EXACT named-form value
 * (sample values hand-derived from the snapshot and the Rust oracles) and
 * re-encodes byte for byte; every `Option` FIELD covers BOTH cases; the two
 * reject vectors pin the Rust `decode` class.
 *
 * Exhaustiveness control: the set of variants the codec supports equals the
 * generated tables' selection (recomputed INDEPENDENTLY from the snapshot),
 * and every `root` accept vector is either handled or in an
 * explicit, count-checked outside list.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { UnsupportedRootVariantError, WireStrictError } from '../../primitives/errors.js';
import { generateIdTables } from '../../ids/generate-ids.js';
import { clientSnapshot } from '../../ids/pinned-member-facts.js';
import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_ENUMS, DB_REQUEST_PAYLOAD_FIELDS, DB_RESPONSE_IDS, DB_RESPONSE_PAYLOAD_ENUMS, DB_RESPONSE_PAYLOAD_FIELDS } from '../../ids/generated/ids.gen.js';
import { SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_NEWTYPES } from '../../ids/generated/nested.gen.js';
import { decodeDbRequest, encodeDbRequest } from '../request.js';
import { decodeDbResponse, encodeDbResponse } from '../response.js';
// Round C4f: the canonical base58 `RecordId` text (`8DfbjXLth7APvt3qQPgtf`,
// raw bytes 0x01..=0x10) reused as the constructed `DdlOpStatus` `op_id`.
import { C4F_FIXED_ID } from '../../__tests__/rounds/c4f/c4f-standalone-vectors.js';
import type { RootStructField } from '../common.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
  readonly variant?: string;
  readonly nilForm?: boolean;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

interface SnapshotVariant {
  readonly wire: string;
  readonly shape: string;
  readonly fields?: readonly LocalField[];
}

interface LocalSerde {
  readonly name: string;
  readonly value?: string;
}
interface LocalField {
  readonly wire: string;
  readonly type: string;
  readonly serde?: readonly LocalSerde[];
}

/**
 * ONE recursive snapshot model shared by every local selector: an enum entry
 * carries `variants` (each optionally its struct/newtype `fields`), a struct
 * or newtype entry carries top-level `fields`.
 */
interface SnapshotType {
  readonly kind?: string;
  readonly verdict?: string;
  readonly impl?: string;
  readonly serde?: readonly LocalSerde[];
  readonly variants?: readonly SnapshotVariant[];
  readonly fields?: readonly LocalField[];
}

const snapshot = clientSnapshot(JSON.parse(readFileSync(new URL('../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json', import.meta.url), 'utf8')) as { readonly types: Record<string, SnapshotType> });

const manifestText = readFileSync(new URL('../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/removal_register/slot_manifest.txt', import.meta.url), 'utf8');

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed vector hex "${hex}"`);
  }
  return Uint8Array.from({ length: hex.length / 2 }, (_, i) => Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

const PAYLOAD_TABLES = {
  DbRequest: DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>,
  DbResponse: DB_RESPONSE_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>,
} as const;

// Round C4d: the seeded NEWTYPE-over-slice-enum payload variants (the
// payload IS the enum value) — supported at the root like a payload variant,
// but carried in `DB_REQUEST_PAYLOAD_ENUMS`, not the member-map tables.
const PAYLOAD_ENUM_TABLES: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  DbRequest: DB_REQUEST_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>,
  DbResponse: DB_RESPONSE_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>,
};

/** True when the root variant payload is supported (member-map or enum table). */
function supportsPayload(type: string, variant: string): boolean {
  return variant in PAYLOAD_TABLES[type as keyof typeof PAYLOAD_TABLES] || variant in PAYLOAD_ENUM_TABLES[type]!;
}

interface IdEntry {
  readonly id: number;
  readonly unit: boolean;
}

const ID_TABLES: Readonly<Record<string, Readonly<Record<string, IdEntry>>>> = {
  DbRequest: DB_REQUEST_IDS as unknown as Readonly<Record<string, IdEntry>>,
  DbResponse: DB_RESPONSE_IDS as unknown as Readonly<Record<string, IdEntry>>,
};

/** The decoded named-form payload of each added terminal accept vector. */
const SAMPLES: Readonly<Record<string, Record<string, unknown>>> = {
  'dbrequest-tx-rollback': { db: 'db0', tx_handle: 9 },
  'dbrequest-change-password-challenge': { client_nonce_cp: new Uint8Array([1, 2, 3]) },
  'dbrequest-set-superuser': { user: 'bob', on: true, hmac: 'beef' },
  'dbrequest-set-superuser-none': { user: 'bob', on: true, hmac: null },
  'dbrequest-set-replicator': { user: 'carol', on: false, hmac: null },
  'dbrequest-get-ddl-op-status': { db: 'db0', repo: 'main', table: 'users', op_id: 'op-1' },
  // Rust `AsOfVisibilityTimeout` (db_message.rs) is the map {0: WireFault, 1-3: u64}; vector 8102840081000a012b02280329 pins internal/43/40/41.
  'dbresponse-as-of-visibility-timeout': { fault: { code: 'internal' }, requested: 43, visible_through: 40, blocking_version: 41 },
  'dbresponse-user-created': { name: 'alice', user_id: new Uint8Array([0xab, 0xcd]) },
  'dbresponse-superuser-set': { user: 'bob', on: true },
  'dbresponse-replicator-set': { user: 'carol', on: false },
  // Numeric round: error payload is the Rust `WireFault` map; vector `810e81000a` pins fault code 10 (`internal`) with every other member skipped, so the named form carries the label alone.
  'dbresponse-error': { code: 'internal' },
  'dbresponse-tx-opened': { tx_handle: 9, snapshot_version: 10, isolation: 'snapshot' },
  'dbresponse-change-password-challenge': {
    server_nonce_cp: new Uint8Array([1, 2, 3, 4]),
    salt: new Uint8Array([0xaa, 0xaa]),
    kdf_memory_kb: 19456,
    kdf_time: 2,
    kdf_parallelism: 1,
    kdf_argon2_version: 19,
  },
};

const ADDED_NAMES = Object.keys(SAMPLES);

/** JSON for comparisons and messages, with the large integers JSON refuses. */
const shown = (value: unknown): string =>
  JSON.stringify(value, (_key, item: unknown) => (typeof item === 'bigint' ? `${item}n` : item));

const rootVectors = vectors.filter((vector) => vector.family === 'root');
const rootAccepts = rootVectors.filter((vector) => vector.kind === 'accept');

function inSlice(type: string, variant: string | undefined): boolean {
  if (variant === undefined) {
    return false;
  }
  const entry = ID_TABLES[type]?.[variant];
  if (entry === undefined) {
    return false;
  }
  return entry.unit || supportsPayload(type, variant);
}

function decodeOf(type: string): (bytes: Uint8Array) => Record<string, unknown> {
  return type === 'DbRequest' ? (bytes) => decodeDbRequest(bytes) : (bytes) => decodeDbResponse(bytes);
}

function encodeOf(type: string): (value: object) => Uint8Array {
  return type === 'DbRequest'
    ? (value) => encodeDbRequest(value as { op: string })
    : (value) => encodeDbResponse(value as { kind: string });
}

function tagOf(type: string): 'op' | 'kind' {
  return type === 'DbRequest' ? 'op' : 'kind';
}

/** Rust type name of a path-carrying type text (`crate::x::Y` → `Y`). */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
}

function unwrap(type: string): string {
  const option = /^Option<(.+)>$/.exec(type);
  let inner = option !== null ? option[1]! : type;
  const vec = /^Vec<(.+)>$/.exec(inner);
  if (vec !== null) {
    inner = vec[1]!;
  }
  return inner;
}

function terminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    // Snapshot `DdlOpState::Failed { fault: WireFault }`: the hand-written
    // wire struct is a member-grammar terminal for the local selector.
    base === 'WireFault' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    // Round C4d/C4l: a fixed `[u8; N]` member is a MEMBER-grammar terminal (mirror of `ids-drift.test.ts` `baseIsTerminal`).
    /^\[u8; \d+\]$/.test(base) ||
    /^[ui](8|16|32|64)$/.test(base)
  );
}

// Round C4m: +the batch request graph adapter family (mirror of `C4M_ADAPTER_ORACLE_SEEDS` in `c4l-seeds.ts`; member bases resolve through the registry, never the slice selection).
const ADAPTER_SEEDS: ReadonlySet<string> = new Set(['DurabilityOverride', 'TableRef', 'TransactionInfo', 'RecordId', 'FieldRuleDto', 'QueryRecord', 'BatchResponse', 'SchemaMigrationSubmission', 'SchemaMigrationMetadata', 'SchemaMigrationFunctionDependencies', 'SchemaMigrationOp', 'BatchRequest', 'QueryEntry', 'SubBatchOp', 'ForEachOp', 'BatchOp', 'DeliverMode', 'SubscribeOp', 'WireFault']);

// Round C4f: the closed BASE58-MEMBER seed — the only slice struct allowed to carry a `crate::wire::record_id_string` `with` on exactly `RecordId` (the `op_id` member of `DdlOpStatus`). A direct base58 `with` on a ROOT payload member gains no admission: it has no closed seed of its own.
const BASE58_MEMBER_SEEDS: ReadonlySet<string> = new Set(['DdlOpStatus']);

/**
 * Round C4f hardening: the EXACT closed set of direct base58 fact names the
 * generator map admits — no suffix heuristic can miss a closed form. Any
 * `with` carrying one of these on a root payload member is a DIRECT base58
 * rider and gains no admission without a closed seed.
 */
const DIRECT_BASE58_FACTS: ReadonlySet<string> = new Set([
  'crate::wire::record_id_string',
  'crate::wire::record_id_string::option',
  'id_as_base58_string',
]);

/** Exact-membership predicate over the closed direct base58 fact names. */
function isDirectBase58Fact(value: string | undefined): boolean {
  return value !== undefined && DIRECT_BASE58_FACTS.has(value);
}

/**
 * Round C4f base58-seed exactness (mirror of the `BASE58_MEMBER_FIELD_SEEDS`
 * audit in `ids/nested-seeds.ts`): the seeded struct carries EXACTLY ONE
 * base58 rider — the pinned `op_id: RecordId` member with the single `with`
 * fact; a mutated/extra rider fails closed.
 */
function base58SeedExact(fields: readonly LocalField[]): boolean {
  // Exactly ONE `op_id` field, raw type EXACTLY `RecordId`, carrying EXACTLY
  // ONE `with` fact with the exact base58 value; NO other field carries any
  // `with` fact (valid or invalid) — so no second `op_id` and no extra rider.
  const opIdFields = fields.filter((field) => field.wire === 'op_id');
  if (opIdFields.length !== 1) return false;
  const opId = opIdFields[0]!;
  if (opId.type !== 'RecordId') return false;
  const withFacts = (opId.serde ?? []).filter((fact) => fact.name === 'with');
  if (withFacts.length !== 1 || withFacts[0]!.value !== 'crate::wire::record_id_string') return false;
  const riders = fields.filter((field) => (field.serde ?? []).some((fact) => fact.name === 'with'));
  return riders.length === 1;
}

// Round C4f: the ADAPTER-MEMBER seed — the only slice struct allowed to close
// over a bare adapter-seed member base in the struct `allIn` check (the
// `StatusRepository` gate feeding the `OperatorStatus` closure of `status`).
const ADAPTER_MEMBER_SEEDS: ReadonlySet<string> = new Set(['StatusRepository']);

// Round C4f: the WIDENED-PARENT oracle seed — the only plain structs allowed
// to close over the widened `usize` terminal (converted exact-byte `usize`
// oracles, mirroring `STRUCT_ORACLE_SEEDS` in `ids/nested-seeds.ts`). Every
// UNSEEDED widened parent fails closed, keeping the unseeded schema-migration
// closure out too (`QueryResult` stays out: unpinned base58 `::option` fact).
const WIDENED_PARENT_SEEDS: ReadonlySet<string> = new Set([
  'BatchLimits',
  'BufferConfigDto',
  'SetBufferConfigOp',
]);

// Round C4f hardening: the CLOSED unseeded-parent reject set — unseeded
// request parents never ride in via the closure (C4j seeds SMSR below).
const C4F_UNSEEDED_SCHEMA_MIGRATION_REQUESTS: ReadonlySet<string> = new Set([
  'SchemaMigrationPlanRequest', 'SchemaMigrationApplyRequest',
]);

// Round C4j (task #2137): direct oracle seed — exact bytes = STATUS_NUMERIC
// payload (schema_migration_admin_op_tests.rs 158-163/184-190, rejects 279-287).
// Round C4k remainder: the five read/DDL structs join the SAME direct-oracle
// gate (f1ec38025 pins each full reached shape; the ids mirrors govern their
// closure — this selector needs only their NAMES as payload member bases).
const C4J_ORACLE_SEEDS: ReadonlySet<string> = new Set(['SchemaMigrationStatusRequest',
  'ReadQuery', 'QueryResult', 'AddSchemaRuleOp', 'CreateTableOp', 'SetTableSchemaOp',
  // Round C4l: the `ReplRepoInfo` replication-repo struct (its exact bytes
  // are pinned inside the `repl_response_tests.rs` Hello goldens); its
  // `[u8; 16]` byte-array member is a MEMBER-grammar terminal the generic
  // `memberSupported` does not classify.
  'ReplRepoInfo',
  // #2831: `f64` members and a newtype enum, pinned by `dbresponse-server-metrics`.
  'MetricSample']);

/**
 * Supported-field membership: no `flatten`, no `deserialize_with` beyond the
 * bytes-neutral `deserialize_tx_isolation`, no `with` beyond `serde_bytes` on
 * exact `Vec<u8>`, the pinned `record_id_wire` on `RecordId`, the scope fence
 * `scope_table_wire` on `Vec<ScopeTable>`, or — ONLY for a
 * caller seeded in `BASE58_MEMBER_SEEDS` — the C4f base58 fact on `RecordId`.
 * A member is admissible when supported and its unwrapped base is terminal,
 * in `slice`, or a closed adapter seed. Shared at MODULE level (ordered
 * before every caller) so both selectors read the ONE declaration (a scoped
 * const would be a TDZ hazard).
 */
function memberSupported(field: LocalField, slice: ReadonlySet<string>, allowBase58Seed = false, usizeAsTerminal = false): boolean {
  const facts = field.serde ?? [];
  if (
    !facts.every(
      (fact) =>
        fact.name !== 'flatten' &&
        // `deserialize_tx_isolation` is bytes-neutral (validates the decoded
        // declaration index): tx_begin stays covered. Any OTHER
        // `deserialize_with` still excludes the member.
        (fact.name !== 'deserialize_with' || fact.value === 'deserialize_tx_isolation') &&
        // Round C4c-2: `serde_bytes` on exact `Vec<u8>` AND the pinned
        // `record_id_wire` on EXACTLY `RecordId`; every other `with` excludes.
        (fact.name !== 'with' ||
          (fact.value === 'serde_bytes' && field.type === 'Vec<u8>') ||
          (fact.value === 'record_id_wire' && shortName(field.type) === 'RecordId') ||
          (fact.value === 'scope_table_wire' && field.type === 'Vec<ScopeTable>') ||
          // Round C4f: the base58 form is admissible ONLY inside the closed
          // `BASE58_MEMBER_SEEDS` structs (not at the root payload level).
          (allowBase58Seed && fact.value === 'crate::wire::record_id_string' && shortName(field.type) === 'RecordId')),
    )
  ) {
    return false;
  }
  if (field.type === 'Vec<u8>' && !facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes')) {
    return false;
  }
  const base = shortName(unwrap(field.type));
  return (
    terminal(base) ||
    // Round C4f: inside the internally tagged seed closure (`ActivityRow`),
    // `usize` is terminal (a u64-width index/count on the wire).
    (usizeAsTerminal && base === 'usize') ||
    slice.has(base) ||
    ADAPTER_SEEDS.has(base) || base === 'ScopeTable'
  );
}

// Round C4d: the INDEPENDENT root-qualified enum-payload seed (mirror of
// `ROOT_ENUM_PAYLOAD_SEEDS` in `ids/nested-seeds.ts`); keys are ROOT-QUALIFIED
// (`<root>:<wire>`) — a bare wire name is ambiguous across the two roots.
const ROOT_ENUM_PAYLOAD_SEEDS: ReadonlySet<string> = new Set(['DbRequest:repl', 'DbResponse:repl']);

// Round C4a: the externally tagged enums whose unit/struct-variant numeric
// bytes a converted oracle pins with exact goldens; mirrors
// `EXT_ENUM_ORACLE_SEEDS` in `ids/generate-nested.ts`.
const EXT_ENUM_SEEDS: ReadonlySet<string> = new Set([
  'VisibilityWait', 'VisibilityState', 'ListOp', 'GroupRef', 'ReplResponse',
  // Round C4d: `ReplRequest` (mirrors `EXT_ENUM_ORACLE_SEEDS`); round C4f:
  // the `DdlOpStatus` payload closure needs the ext `DdlOpKind`/`DdlOpState`.
  'ReplRequest', 'DdlOpKind', 'DdlOpState',
]);

// Round C4f: the INTERNALLY TAGGED enum seed — the only derived internally
// tagged (`serde` `tag`) enum admitted into the slice, via the closure rule
// below (the `ActivityRow` closure behind `ActivityPage`).
const INTERNALLY_TAGGED_SEEDS: ReadonlySet<string> = new Set(['ActivityRow']);

/**
 * The INDEPENDENT slice-variant rule over the snapshot (the oracle): the
 * fixed-point selection of round C3 (verdict `indexed` plain unit enums,
 * TRANSPARENT newtypes over a terminal, and DERIVED plain structs whose
 * unwrapped member bases are terminal or in the slice), then a root variant
 * is in the payload slice when it is a non-empty struct whose members are
 * all supported or a newtype over a slice STRUCT. Round C4f closures: the
 * seeded ext enums (behind `DdlOpStatus`/`BASE58_MEMBER_SEEDS`), the seeded
 * internally tagged `ActivityRow` closure, the `StatusRepository` gate and
 * the widened-parent oracle gate. All seeds are CLOSED — unseeded riders
 * stay out.
 */
function sliceSelection(): ReadonlySet<string> {
  return sliceSelectionOf(snapshot);
}

/** `sliceSelection` over an EXPLICIT snapshot (the mutated-snapshot control). */
function sliceSelectionOf(snap: typeof snapshot): ReadonlySet<string> {
  const types = snap.types;
  const slice = new Set<string>(['SecretString']);
  // Supported-field membership and the closed adapter seeds live at the
  // module level (see `memberSupported` above).
  let changed = true;
  while (changed) {
    changed = false;
    for (const name of Object.keys(types)) {
      const entry = types[name]!;
      if (slice.has(name)) continue;
      if (ADAPTER_SEEDS.has(name) && entry.impl === 'derived') continue;
      const extSeed =
        entry.kind === 'enum' && (EXT_ENUM_SEEDS.has(name) || name === 'ReplResponse') && entry.impl === 'derived';
      const internallyTaggedSeed =
        entry.kind === 'enum' &&
        entry.impl === 'derived' &&
        INTERNALLY_TAGGED_SEEDS.has(name) &&
        (entry.serde ?? []).some((fact) => fact.name === 'tag') &&
        !(entry.serde ?? []).some((fact) => fact.name === 'flatten');
      if (entry.verdict !== 'indexed' && !extSeed && !internallyTaggedSeed) continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit')) {
          slice.add(name);
          changed = true;
        } else if (EXT_ENUM_SEEDS.has(name) || name === 'ReplResponse') {
          // Round C4f hardening: the seeded externally tagged enums are
          // admitted ONLY under a STRUCTURAL check — every variant is unit or
          // a NON-EMPTY struct whose members are ALL `memberSupported` (no
          // unsupported serde). A malformed member (e.g. `String` mutated to
          // `Option<Box<X>>`) fails closed: the enum — and everything closing
          // over it — stays out of the slice.
          const variants = entry.variants ?? [];
          const structurallyClosed =
            variants.length > 0 &&
            variants.every(
              (variant) =>
                variant.shape === 'unit' ||
                (variant.shape === 'struct' &&
                  (variant.fields ?? []).length > 0 &&
                  (variant.fields ?? []).every((field) => memberSupported(field, slice))),
            );
          if (structurallyClosed) {
            slice.add(name);
            changed = true;
          }
        } else if (internallyTaggedSeed) {
          // Round C4f: the seeded internally tagged closure — EVERY variant is
          // a non-empty struct with all-supported members (the `ActivityRow`
          // closure behind `ActivityPage`); unit/newtype variants stay out,
          // so unseeded tagged enums never ride in.
          const variants = entry.variants ?? [];
          const closed =
            variants.length > 0 &&
            variants.every(
              (variant) =>
                variant.shape === 'struct' &&
                (variant.fields ?? []).length > 0 &&
                (variant.fields ?? []).every((field) => memberSupported(field, slice, false, true)),
            );
          if (closed) {
            slice.add(name);
            changed = true;
          }
        }
      } else if (entry.kind === 'newtype') {
        const fields = entry.fields ?? [];
        // Only TRANSPARENT newtypes over a terminal are eligible (the
        // top-level `serde` facts must carry the `transparent` attribute).
        if (!(entry.serde ?? []).some((fact) => fact.name === 'transparent')) continue;
        if (fields.length === 1 && terminal(fields[0]!.type)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'struct') {
        // Round C4f hardening: the unseeded schema migration request parents
        // fail closed EXPLICITLY (exact name) even when Target is selectable.
        if (C4F_UNSEEDED_SCHEMA_MIGRATION_REQUESTS.has(name)) continue;
        if (C4J_ORACLE_SEEDS.has(name)) {
          // Round C4j: joins WITHOUT its `SchemaMigrationTarget` base selected.
          if ((entry.impl === 'derived' || entry.impl === 'hand_written') && (entry.fields ?? []).length > 0) {
            slice.add(name);
            changed = true;
          }
          continue;
        }
        if (entry.impl !== 'derived') continue;
        const fields = entry.fields ?? [];
        if (fields.length === 0) continue;
        const base58Seed = BASE58_MEMBER_SEEDS.has(name);
        // Round C4f: the seeded base58 struct must carry EXACTLY the pinned
        // single `op_id: RecordId` base58 rider; a mutated rider set fails
        // closed. The widened-parent gate: `usize` is terminal ONLY for the
        // seeded widened parents (and, through its own flag, inside the
        // `ActivityRow` internally tagged closure above).
        if (base58Seed && !base58SeedExact(fields)) continue;
        const widenedSeed = WIDENED_PARENT_SEEDS.has(name);
        const supported = fields.every((field) => memberSupported(field, slice, base58Seed, widenedSeed));
        // The struct closure `allIn` check accepts adapter-seed bases ONLY for
        // the seeded structs (`BASE58_MEMBER_SEEDS` / the adapter-member seed
        // set) — every other struct still requires terminal-or-slice bases.
        const adapterBaseOk = base58Seed || ADAPTER_MEMBER_SEEDS.has(name);
        const allIn =
          supported &&
          fields.every((field) => {
            const base = shortName(unwrap(field.type));
            return (
              terminal(base) ||
              (widenedSeed && base === 'usize') ||
              slice.has(base) ||
              (adapterBaseOk && ADAPTER_SEEDS.has(base))
            );
          });
        if (allIn) {
          slice.add(name);
          changed = true;
        }
      }
    }
  }
  return slice;
}

/**
 * Round C4d: the INDEPENDENT selector for the `<ROOT>_PAYLOAD_ENUMS` tables: a
 * NEWTYPE root variant carrying EXACTLY one member whose inner type is a slice
 * EXTERNALLY TAGGED ENUM, admitted ONLY behind the root-qualified seed key
 * `${root}:${wire}` — another root reusing `repl` cannot join, and a newtype
 * over a slice STRUCT or a transparent newtype is never admitted here.
 */
/**
 * The root entries of the snapshot ALWAYS carry `variants` (root invariant:
 * both roots are externally tagged enums with non-empty variant lists); this
 * guard keeps the widened typing honest without bare non-null assertions.
 */
function rootVariantsOf(root: string, types: typeof snapshot.types): readonly SnapshotVariant[] {
  const variants = types[root]?.variants;
  if (variants === undefined) {
    throw new Error(`snapshot root "${root}" has no variants`);
  }
  return variants;
}

function selectedEnumPayloadVariants(root: string, slice: ReadonlySet<string>): readonly string[] {
  const selected: string[] = [];
  const types = snapshot.types;
  for (const variant of rootVariantsOf(root, types)) {
    if (variant.shape !== 'newtype') continue;
    const fields = variant.fields ?? [];
    if (fields.length !== 1) continue;
    const base = shortName(fields[0]!.type);
    const entry = types[base];
    if (
      ROOT_ENUM_PAYLOAD_SEEDS.has(`${root}:${variant.wire}`) &&
      EXT_ENUM_SEEDS.has(base) &&
      slice.has(base) &&
      entry !== undefined &&
      entry.kind === 'enum' &&
      // Externally tagged (no enum-level `flatten`) and NOT an all-unit
      // enum: at least one non-unit variant (mirrors `payloadEnumType`).
      !(entry.serde ?? []).some((fact) => fact.name === 'flatten') &&
      (entry.variants ?? []).some((candidate) => candidate.shape !== 'unit')
    ) {
      selected.push(variant.wire);
    }
  }
  return selected;
}

/** The INDEPENDENT root payload selection (member map): the C3 variant rule
 * plus the C4c-2 seeded adapter gate, over `sliceSelection()`. */
function selectedPayloadVariants(root: string): readonly string[] {
  return selectedPayloadVariantsOf(root, snapshot);
}

/** `selectedPayloadVariants` over an EXPLICIT snapshot (the control test). */
function selectedPayloadVariantsOf(root: string, snap: typeof snapshot): readonly string[] {
  const types = snap.types;
  const slice = sliceSelectionOf(snap);
  // Round C4k remainder: +`record` (cursor_roots_tests.rs pins the exact
  // root literals `81 1b 81 00 07` NUMERIC / 21 B NAMED).
  // Round C4l: +`batch`/+`tx_batch` (the `Batch`/`TxBatch` payloads ride the adapter-owned `BatchResponse`; `response_tests.rs` BATCH/TX_BATCH_NUMERIC, 64 B at ids 3/16).
  const PAYLOAD_ADAPTER_SEEDS: ReadonlySet<string> = new Set(['get_record', 'tx_committed', 'record', 'batch', 'tx_batch', 'execute', 'tx_execute', 'as_of_visibility_timeout', 'error']);
  const selected: string[] = [];
  for (const variant of rootVariantsOf(root, snap.types)) {
    if (variant.shape === 'unit' || !variant.fields || variant.fields.length === 0) {
      continue;
    }
    if (variant.shape === 'newtype') {
      const base = shortName(variant.fields[0]!.type);
      const structEntry = types[base];
      // Round C4c-2/C4l: a NEWTYPE over an ADAPTER-OWNED struct joins only
      // behind the payload seed set (mirror of `generate-ids.ts`
      // `ROOT_ADAPTER_PAYLOAD_SEEDS`); a slice STRUCT rides the plain rule.
      if (ADAPTER_SEEDS.has(base) && PAYLOAD_ADAPTER_SEEDS.has(variant.wire)) {
        selected.push(variant.wire);
        continue;
      }
      if (slice.has(base) && structEntry !== undefined && structEntry.kind === 'struct') {
        selected.push(variant.wire);
      }
      continue;
    }
    // Round C4f guard: a DIRECT base58 `with` (any EXACT closed fact name —
    // never a suffix heuristic) on a root payload member gains NO admission:
    // the base58 rule is closed to `DdlOpStatus` inside the slice; a root
    // payload carrying it directly has no closed seed of its own. The current
    // C4f root variants (`ddl_op_status`, `status`, `activity_page`) need no such field.
    const ridesDirectBase58 = (variant.fields as readonly LocalField[]).some((field) =>
      (field.serde ?? []).some((fact) => fact.name === 'with' && isDirectBase58Fact(fact.value)),
    );
    if (ridesDirectBase58) {
      continue;
    }
    const ridesAdapter = (variant.fields as readonly LocalField[]).some((field) =>
      ADAPTER_SEEDS.has(shortName(unwrap(field.type))) || shortName(unwrap(field.type)) === 'QueryRecord');
    if (ridesAdapter && !PAYLOAD_ADAPTER_SEEDS.has(variant.wire)) {
      continue;
    }
    const allIn = (variant.fields as readonly LocalField[]).every((field) => memberSupported(field, slice));
    if (allIn) {
      selected.push(variant.wire);
    }
  }
  return selected;
}

describe('round C2 terminal payload variants: vectors', () => {
  it('every added terminal accept vector decodes to its EXACT named form and re-encodes byte for byte', () => {
    const failures: string[] = [];
    for (const name of ADDED_NAMES) {
      const vector = rootAccepts.find((candidate) => candidate.name === name);
      if (vector === undefined) {
        failures.push(`missing accept vector "${name}"`);
        continue;
      }
      const decoded = decodeOf(vector.type)(bytesOfHex(vector.hex));
      const expected = { [tagOf(vector.type)]: vector.variant, ...SAMPLES[name] };
      if (JSON.stringify(decoded) !== JSON.stringify(expected)) {
        failures.push(`${name}: decoded ${JSON.stringify(decoded)} != ${JSON.stringify(expected)}`);
        continue;
      }
      const reEncoded = encodeOf(vector.type)(decoded);
      if (hexOf(reEncoded) !== vector.hex) {
        failures.push(`${name}: re-encoded ${hexOf(reEncoded)} != ${vector.hex}`);
      }
    }
    expect(failures, `${ADDED_NAMES.length} added vectors`).toEqual([]);
    // The four retired api-token vectors are now JSON rejects (their variants
    // carry tombstoned slots in the frozen manifest), so 17 → 13.
    expect(ADDED_NAMES.length).toBe(13);
  });

  it('every Option MEMBER covers BOTH cases: a typed Some and None, per field', () => {
    /** A valid `Some` payload for each generated terminal field type. */
    function someValueOf(field: RootStructField): unknown {
      if (field.type in SLICE_ENUMS) {
        return (SLICE_ENUMS as Readonly<Record<string, readonly string[]>>)[field.type]![0]!;
      }
      if (field.type in SLICE_NEWTYPES) {
        return (SLICE_NEWTYPES as Readonly<Record<string, string>>)[field.type] === 'bytes'
          ? new Uint8Array([0xd4])
          : 1;
      }
      // Round C4a: an externally tagged enum member takes its unit variant
      // wire name (the C3 unit-enum named form).
      if (field.type in SLICE_EXT_ENUMS) {
        // A unit variant takes its wire name directly; a struct variant needs
        // `{ variant, ...fields }` built from the table's first variant.
        const table = (SLICE_EXT_ENUMS as unknown as Readonly<Record<string, {
          variants: readonly { wire: string; unit: boolean; fields: readonly { wire: string }[] }[];
        }>>)[field.type]!;
        const first = table.variants[0]!;
        if (first.unit) {
          return first.wire;
        }
        const payload: Record<string, unknown> = { variant: first.wire };
        for (const member of first.fields) {
          payload[member.wire] = someValueOf(member as unknown as RootStructField);
        }
        return payload;
      }
      // Rust `DdlOpKind::Other` is a UNIT variant: the named form is the
      // bare wire string (the ext table no longer models a struct variant).
      if (field.type === 'DdlOpStatus') {
        return { op_id: C4F_FIXED_ID, kind: 'other', state: 'in_progress' };
      }
      switch (field.type) {
        case 'string':
          return 'opt-some';
        case 'bytes':
          return new Uint8Array([0xd4]);
        case 'bool':
          return true;
        case 'string-array':
          return ['opt'];
        default:
          return field.type.startsWith('u') ? 1 : -1;
      }
    }

    const SYNTHETIC_BASES: Readonly<Record<string, Record<string, unknown>>> = { 'DbRequest.list_auth_keys': { op: 'list_auth_keys', for_user: null }, 'DbRequest.begin_auth_key_enrollment': { op: 'begin_auth_key_enrollment', for_user: null, algorithm: 'ed25519', public_key: new Uint8Array([1]), label: 'lab' }, 'DbRequest.add_auth_key': { op: 'add_auth_key', for_user: null, challenge_id: 'ch-1', public_key: new Uint8Array([2]), signature: new Uint8Array([3]) }, 'DbRequest.revoke_auth_key': { op: 'revoke_auth_key', for_user: null, kid: 'k-1' } };

    const failures: string[] = []; let checked = 0;
    for (const [type, table] of Object.entries(PAYLOAD_TABLES)) {
      for (const [wire, fields] of Object.entries(table)) {
        const optionFields = fields.filter((field) => field.option);
        if (optionFields.length === 0) {
          continue;
        }
        const vector = rootAccepts.find((candidate) => candidate.type === type && candidate.variant === wire);
        const base = SYNTHETIC_BASES[`${type}.${wire}`];
        if (vector === undefined && base === undefined) { failures.push(`no accept vector for Option variant ${type}.${wire}`); continue; }
        const decoded = vector !== undefined ? decodeOf(type)(bytesOfHex(vector.hex)) : decodeOf(type)(encodeOf(type)(base!));
        for (const field of optionFields) {
          const someForm: Record<string, unknown> = { ...decoded, [field.wire]: someValueOf(field) };
          const someBytes = encodeOf(type)(someForm);
          const someDecoded = decodeOf(type)(someBytes);
          if (shown(someDecoded) !== shown(someForm)) {
            failures.push(`${type}.${wire}.${field.wire}: Some decoded ${shown(someDecoded)} != ${shown(someForm)}`);
            continue;
          }
          if (hexOf(encodeOf(type)(someDecoded)) !== hexOf(someBytes)) {
            failures.push(`${type}.${wire}.${field.wire}: Some form does not round-trip stably`);
          }
          // NONE: null for THIS field alone (other fields keep the vector's values).
          const noneForm: Record<string, unknown> = { ...decoded, [field.wire]: null };
          const noneBytes = encodeOf(type)(noneForm);
          const noneDecoded = decodeOf(type)(noneBytes);
          if (shown(noneDecoded) !== shown(noneForm)) {
            failures.push(`${type}.${wire}.${field.wire}: None decoded ${shown(noneDecoded)} != ${shown(noneForm)}`);
            continue;
          }
          if (hexOf(encodeOf(type)(noneDecoded)) !== hexOf(noneBytes)) {
            failures.push(`${type}.${wire}.${field.wire}: None form does not round-trip stably`);
          }
          // With the other fields held fixed, Some and None of THIS field must differ.
          if (hexOf(someBytes) === hexOf(noneBytes)) {
            failures.push(`${type}.${wire}.${field.wire}: Some and None encodes are identical`);
          }
          checked += 1;
        }
      }
    }
    expect(failures).toEqual([]);
    const totalOptionFields = Object.values(PAYLOAD_TABLES).flatMap((table) => Object.values(table)).reduce((sum, fields) => sum + fields.filter((field) => field.option).length, 0);
    expect(checked).toBe(totalOptionFields);
  });

  it('every generated Option member is covered, and the count matches the snapshot-derived selection', () => {
    const derived = Object.values(PAYLOAD_TABLES).flatMap((table) => Object.values(table)).reduce((sum, fields) => sum + fields.filter((field) => field.option).length, 0);
    let snapshotDerived = 0;
    for (const root of ['DbRequest', 'DbResponse'] as const) for (const wire of selectedPayloadVariantsOf(root, snapshot)) {
      if (!(wire in PAYLOAD_TABLES[root])) continue;
      const variant = rootVariantsOf(root, snapshot.types).find((candidate) => candidate.wire === wire);
      if (variant?.fields === undefined) continue;
      const fields = variant.shape === 'newtype' && variant.fields.length === 1 && !ADAPTER_SEEDS.has(shortName(variant.fields[0]!.type)) ? snapshot.types[shortName(variant.fields[0]!.type)]?.fields ?? variant.fields : variant.fields;
      snapshotDerived += fields.filter((field) => /^Option<.+>$/.test(field.type)).length;
    }
    expect(snapshotDerived).toBe(derived);
  });

  it('an ABSENT Option member decodes to null (serde missing_field → None) and re-encodes as the None bytes', () => {
    // {11: {0: "bob", 1: true}} — set_superuser WITHOUT the hmac member at all.
    const bytes = new Uint8Array([0x81, 0x0b, 0x82, 0x00, 0xa3, 0x62, 0x6f, 0x62, 0x01, 0xc3]);
    const decoded = decodeDbRequest(bytes);
    expect(decoded).toEqual({ op: 'set_superuser', user: 'bob', on: true, hmac: null });
    // The absent-Option decode is byte-identical to the explicit-None form.
    expect(hexOf(encodeDbRequest(decoded))).toBe('810b8300a3626f6201c302c0');
  });

  it('an absent REQUIRED member still fails with the decode class', () => {
    // {7: {0: "db0"}} — tx_rollback without tx_handle (a non-Option member).
    const bytes = new Uint8Array([0x81, 0x07, 0x81, 0x00, 0xa3, 0x64, 0x62, 0x30]);
    try {
      decodeDbRequest(bytes);
      expect.unreachable('decode must reject the missing required member');
    } catch (err) {
      expect(err).toBeInstanceOf(WireStrictError);
      expect((err as WireStrictError).kind).toBe('decode');
    }
  });

  it('the two error-variant reject vectors fail with the Rust decode class', () => {
    const wrongType = vectors.find((vector) => vector.name === 'dbresponse-reject-error-wrong-member-type');
    const missing = vectors.find((vector) => vector.name === 'dbresponse-reject-error-missing-member');
    expect(wrongType?.error).toBe('decode');
    expect(missing?.error).toBe('decode');
    for (const vector of [wrongType, missing]) {
      try {
        decodeDbResponse(bytesOfHex(vector!.hex));
        expect.unreachable('decode must reject the malformed error frame');
      } catch (err) {
        expect(err).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind).toBe('decode');
      }
    }
  });

  it('strictness on the encode side: wrong member type is a TypeError, missing required member is invalid-shape', () => {
    expect(() => encodeDbResponse({ kind: 'error', code: 7, message: 'no row' })).toThrowError(TypeError);
    expect(() => encodeDbResponse({ kind: 'error', code: 'unknown_code' })).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
    expect(() => encodeDbResponse({ kind: 'error', code: 'x', message: 'y', extra: 1 })).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
    // An Option member absent from the value is None and encodes as canonical nil.
    const absent = encodeDbRequest({ op: 'set_superuser', user: 'bob', on: true });
    expect(hexOf(absent)).toBe('810b8300a3626f6201c302c0');
    // A REQUIRED member that is explicitly null/undefined is NOT None: it flows
    // to its typed writer and is rejected (string members here).
    expect(() => encodeDbResponse({ kind: 'error', code: null, message: 'x' })).toThrowError(TypeError);
    expect(() => encodeDbResponse({ kind: 'error', code: undefined, message: 'x' })).toThrowError(TypeError);
    // An Option member that is explicitly undefined (not just absent) is None.
    const undefinedOption = encodeDbRequest({ op: 'set_superuser', user: 'bob', on: true, hmac: undefined });
    expect(hexOf(undefinedOption)).toBe('810b8300a3626f6201c302c0');
  });

  // Round C4m: `execute`/`tx_execute` gained readers over the BatchRequest
  // adapter, so NO variant is outside the slice. A known STRUCT variant
  // decoded without members fails with the typed classes, and only an
  // UNKNOWN variant name still raises UnsupportedRootVariantError on encode.
  it('every known variant is inside the slice; typed failures replace the unsupported path', () => {
    for (const [type, wire] of [['DbRequest', 'execute'], ['DbRequest', 'tx_execute']] as const) {
      const entry = ID_TABLES[type]![wire]!;
      const frame = new Uint8Array([0x81, entry.id, 0x80]);
      try {
        decodeOf(type)(frame);
        expect.unreachable('decode must reject the member-less struct payload');
      } catch (err) {
        expect(err).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind).toBe('decode');
      }
      try {
        encodeOf(type)({ [tagOf(type)]: wire });
        expect.unreachable('encode must reject the member-less struct value');
      } catch (err) {
        expect(err).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind).toBe('invalid-shape');
      }
    }
    // Only an UNKNOWN variant name still raises UnsupportedRootVariantError
    // (the variant is asserted in `root.test.ts`).
    expect(() => encodeOf('DbRequest')({ op: 'no_such_variant' })).toThrowError(UnsupportedRootVariantError);
  });

  it('the supported payload variants equal the independently recomputed slice selection, per root', () => {
    expect(Object.keys(PAYLOAD_TABLES.DbRequest)).toEqual(selectedPayloadVariants('DbRequest'));
    expect(Object.keys(PAYLOAD_TABLES.DbResponse)).toEqual(selectedPayloadVariants('DbResponse'));
    // Round C4d: each generated per-root enum-payload table is compared
    // against the INDEPENDENT root-qualified selector (never a hardcoded
    // table key list), and the seeded variant stays OUT of the member-map
    // payload selection (it lives in the enum table only).
    const slice = sliceSelection();
    expect(Object.keys(PAYLOAD_ENUM_TABLES.DbRequest)).toEqual(selectedEnumPayloadVariants('DbRequest', slice));
    expect(Object.keys(PAYLOAD_ENUM_TABLES.DbResponse)).toEqual(selectedEnumPayloadVariants('DbResponse', slice));
    expect(selectedPayloadVariants('DbRequest')).not.toContain('repl');
    expect(selectedPayloadVariants('DbResponse')).not.toContain('repl');
  });

  it('C4f control: a direct base58 `with` on a root payload member stays unseeded and excluded', () => {
    // The C4f root variants ARE selected, and none of them carries a direct
    // base58 member (their closure runs through `DdlOpStatus` in the slice).
    const response = selectedPayloadVariants('DbResponse');
    expect(response).toEqual(expect.arrayContaining(['ddl_op_status', 'status', 'activity_page']));
    for (const wire of response) {
      const variant = rootVariantsOf('DbResponse', snapshot.types).find((candidate) => candidate.wire === wire)!;
      const directBase58 = (variant.fields ?? []).some((field) =>
        (field.serde ?? []).some((fact) => fact.name === 'with' && isDirectBase58Fact(fact.value)),
      );
      expect(directBase58, wire).toBe(false);
    }
    // Mutated-snapshot controls: switching `get_record.key` from the pinned
    // `record_id_wire` to a DIRECT base58 form is the unseeded direct-root
    // base58 rider — `get_record` leaves the selection. BOTH closed fact
    // spellings are probed (`crate::wire::record_id_string` and the bare
    // `id_as_base58_string` a suffix heuristic would miss).
    expect(selectedPayloadVariants('DbRequest')).toContain('get_record');
    const mutatedWithFact = JSON.parse(JSON.stringify(snapshot)) as typeof snapshot;
    const variantWithFact = rootVariantsOf('DbRequest', mutatedWithFact.types).find(
      (candidate) => candidate.wire === 'get_record',
    )!;
    const keyFact = variantWithFact.fields!.find((field) => field.wire === 'key')! as unknown as {
      type: string;
      serde: { name: string; value: string }[];
    };
    expect(keyFact.type).toBe('RecordId');
    keyFact.serde = [{ name: 'with', value: 'crate::wire::record_id_string' }];
    expect(selectedPayloadVariantsOf('DbRequest', mutatedWithFact)).not.toContain('get_record');

    // SECOND mutation: the bare `id_as_base58_string` closed form is excluded
    // by the exact-set selector AND by the ACTUAL generator (no admission).
    const mutatedBare = JSON.parse(JSON.stringify(snapshot)) as typeof snapshot;
    const variantBare = rootVariantsOf('DbRequest', mutatedBare.types).find(
      (candidate) => candidate.wire === 'get_record',
    )!;
    const keyBare = variantBare.fields!.find((field) => field.wire === 'key')! as unknown as {
      type: string;
      serde: { name: string; value: string }[];
    };
    expect(keyBare.type).toBe('RecordId');
    keyBare.serde = [{ name: 'with', value: 'id_as_base58_string' }];
    expect(selectedPayloadVariantsOf('DbRequest', mutatedBare)).not.toContain('get_record');
    // PRODUCTION generator truth: `generateIdTables` over EACH mutated
    // snapshot must also drop the `get_record` payload-field entry, while the
    // original snapshot still selects it — the difference is the mutation alone.
    expect(generateIdTables(mutatedWithFact, manifestText)).not.toContain(`'get_record': Object.freeze([`);
    expect(generateIdTables(mutatedBare, manifestText)).not.toContain(`'get_record': Object.freeze([`);
    expect(generateIdTables(snapshot, manifestText)).toContain(`'get_record': Object.freeze([`);
  });

  it('C4f control: a duplicated `op_id` member or a doubled base58 `with` fact fails the DdlOpStatus seed closed', () => {
    expect(sliceSelectionOf(snapshot).has('DdlOpStatus')).toBe(true);

    // A SECOND `op_id` field (duplicate same wire name) fails the exact seed.
    const dupField = JSON.parse(JSON.stringify(snapshot)) as typeof snapshot;
    const dupFields = dupField.types.DdlOpStatus!.fields as LocalField[];
    dupFields.push({ ...dupFields.find((field) => field.wire === 'op_id')! });
    expect(sliceSelectionOf(dupField).has('DdlOpStatus')).toBe(false);

    // A DOUBLED identical `with` fact on the single `op_id` field also fails
    // the exact seed (exactly one base58 `with` fact is required).
    const dupFact = JSON.parse(JSON.stringify(snapshot)) as typeof snapshot;
    const opId = (dupFact.types.DdlOpStatus!.fields as LocalField[]).find((field) => field.wire === 'op_id')! as unknown as {
      readonly serde: { readonly name: string; readonly value: string }[];
    };
    opId.serde.push({ ...opId.serde[0]! });
    expect(sliceSelectionOf(dupFact).has('DdlOpStatus')).toBe(false);
  });

  it('C4f control: even when SchemaMigrationTarget is made selectable, its unseeded request parents stay excluded (C4j updates the status request)', () => {
    const migrationRequests = [
      'SchemaMigrationPlanRequest', 'SchemaMigrationApplyRequest',
    ];
    // Round C4j (task #2137) seeded `SchemaMigrationStatusRequest` directly
    // (its STATUS_NUMERIC payload bytes are pinned): baseline = request IN,
    // the two unseeded siblings out.
    expect(sliceSelectionOf(snapshot).has('SchemaMigrationStatusRequest')).toBe(true);
    for (const name of migrationRequests) expect(sliceSelectionOf(snapshot).has(name)).toBe(false);
    expect(snapshot.types.SchemaMigrationStatusResult!.verdict).toBe('named');
    expect(sliceSelectionOf(snapshot).has('SchemaMigrationStatusResult')).toBe(false);
    // MUTATION: neutralize the unseeded base58 rider so `SchemaMigrationTarget`
    // becomes selectable; STRUCTURAL clone — no readonly mutation.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as typeof snapshot;
    const oldTarget = mutated.types.SchemaMigrationTarget!;
    const newFields: { wire: string; type: string; serde: { name: string; value?: string }[] }[] = (oldTarget.fields ?? []).map((field) => ({ wire: field.wire, type: field.type, serde: (field.serde ?? []).map((fact) => ({ ...fact })) }));
    newFields[0] = { ...newFields[0]!, type: 'String', serde: [] };
    mutated.types.SchemaMigrationTarget = { ...oldTarget, fields: newFields };
    expect(sliceSelectionOf(mutated).has('SchemaMigrationTarget')).toBe(true);
    // The C4j direct seed keeps the status request in; the siblings fail closed.
    expect(sliceSelectionOf(mutated).has('SchemaMigrationStatusRequest')).toBe(true);
    for (const name of migrationRequests) expect(sliceSelectionOf(mutated).has(name)).toBe(false);
    // The gate rejects the EXACT names only — unrelated structs still close.
    expect(sliceSelectionOf(mutated).has('DdlOpStatus')).toBe(true);
  });

  it('C4f control: a malformed DdlOpKind member drops DdlOpKind from the slice and the ddl_op_status selector', () => {
    // Baseline: both ext enums are structurally seeded in; `DdlOpStatus`
    // closes over both, selecting the `ddl_op_status` payload.
    expect(sliceSelectionOf(snapshot).has('DdlOpKind')).toBe(true);
    expect(sliceSelectionOf(snapshot).has('DdlOpState')).toBe(true);
    expect(selectedPayloadVariantsOf('DbResponse', snapshot)).toContain('ddl_op_status');
    // MUTATION: the plain `String` `index_name` of the `drop_hash_index` variant
    // becomes `Option<Box<DdlOpKind>>` (neither terminal, slice, nor adapter
    // seed). The structural check fails `DdlOpKind` closed; `DdlOpStatus` loses
    // its `kind` base and leaves; `ddl_op_status` drops; `DdlOpState` stays in.
    const mutated = JSON.parse(JSON.stringify(snapshot)) as typeof snapshot;
    const dropHashIndex = mutated.types.DdlOpKind!.variants!.find((variant) => variant.wire === 'drop_hash_index')!;
    const indexName = dropHashIndex.fields!.find((field) => field.wire === 'index_name')! as { type: string };
    expect(indexName.type).toBe('String');
    indexName.type = 'Option<Box<DdlOpKind>>';
    const mutatedSlice = sliceSelectionOf(mutated);
    expect(mutatedSlice.has('DdlOpKind')).toBe(false);
    expect(mutatedSlice.has('DdlOpState')).toBe(true);
    expect(mutatedSlice.has('DdlOpStatus')).toBe(false);
    expect(selectedPayloadVariantsOf('DbResponse', mutated)).not.toContain('ddl_op_status');
    expect(selectedPayloadVariantsOf('DbResponse', mutated)).toEqual(
      selectedPayloadVariantsOf('DbResponse', snapshot).filter((wire) => wire !== 'ddl_op_status'),
    );
  });

  it('the codec behaviourally supports exactly the generated selection, probed in both directions over the full inventory', () => {
    const throwsUnsupported = (run: () => unknown): boolean => {
      try {
        run();
      } catch (err) {
        return err instanceof UnsupportedRootVariantError;
      }
      return false;
    };
    for (const type of ['DbRequest', 'DbResponse'] as const) {
      const table = ID_TABLES[type]!;
      for (const [wire, entry] of Object.entries(table)) {
        const supported = entry.unit || supportsPayload(type, wire);
        expect(
          throwsUnsupported(() => encodeOf(type)({ [tagOf(type)]: wire })),
          `${type}.${wire} encode`,
        ).toBe(!supported);
        if (!entry.unit) {
          const frame = new Uint8Array([0x81, entry.id, 0x80]);
          expect(
            throwsUnsupported(() => decodeOf(type)(frame)),
            `${type}.${wire} decode`,
          ).toBe(!supported);
        }
      }
    }
  });

  it('a string with a lone surrogate is rejected on encode instead of being silently replaced', () => {
    // Numeric round: the error payload is the `WireFault` map, so a lone surrogate never reaches `writeStr` — an unknown fault-code label (or the retired `message` member) is refused as invalid-shape, exactly like Rust's `WireFault::validate` on the serialize path.
    expect(() => encodeDbResponse({ kind: 'error', code: '\uD800' })).toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
    expect(() => encodeDbResponse({ kind: 'error', code: 'ok', message: 'a\uDC00b' })).toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
  });

  it('every root accept vector is handled — the outside list is empty after the C4m execute admission', () => {
    // Routed: variant-carrying vectors outside the slice count as outside; no-variant ones stay HANDLED only if they round-trip byte for byte.
    const failures: string[] = [];
    const tryRound = (vector: (typeof rootAccepts)[number]) => { try { const decoded = decodeOf(vector.type)(bytesOfHex(vector.hex)); if (hexOf(encodeOf(vector.type)(decoded)) !== vector.hex) failures.push(`${vector.name}: re-encoded bytes differ from the vector hex`); } catch (error) { failures.push(`${vector.name}: ${(error as Error).message}`); } };
    const outside = rootAccepts.filter((vector) => !inSlice(vector.type, vector.variant) && (vector.variant !== undefined || (tryRound(vector), false)));
    expect(outside.map((vector) => vector.name)).toEqual([]);
    expect(failures).toEqual([]);
  });
});
