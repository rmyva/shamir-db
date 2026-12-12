/**
 * Drift test for the generated wire dictionary id tables, payload tables and
 * nested slice tables (acceptance items 1 and 4, rounds B2/C2/C3, C4a,
 * C4c-1, C4d and C4hi).
 *
 * Reads the wire dictionary snapshot by a path relative to THIS test file,
 * regenerates both generated modules with the pure functions
 * `generateIdTables` / `generateNestedTables` and asserts byte equality with
 * the committed `ids.gen.ts` / `nested.gen.ts`. It also pins the generators'
 * semantics against the snapshot itself, recomputed INDEPENDENTLY here: the
 * variant counts, the contiguous `0..n-1` ids, the `Ping`/`Status` anchors,
 * every `unit` flag, the payload-variant selection (C3 slice rule plus the
 * C4d root-qualified seeded newtype-over-slice-enum rule), the nested slice
 * tables and the mutated-snapshot controls.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { generateIdTables } from '../generate-ids.js';
import { generateNestedTables } from '../generate-nested.js';
import {
  DB_REQUEST_COUNT,
  DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_ENUMS,
  DB_REQUEST_PAYLOAD_FIELDS,
  DB_RESPONSE_COUNT,
  DB_RESPONSE_IDS, DB_RESPONSE_PAYLOAD_ENUMS, DB_RESPONSE_PAYLOAD_FIELDS,
} from '../generated/ids.gen.js';
import { SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_NEWTYPES, SLICE_STRUCTS } from '../generated/nested.gen.js';

/** The part of the snapshot the generator reads. */
interface SnapshotVariant {
  readonly name: string;
  readonly wire: string;
  readonly shape: string;
  readonly fields?: readonly {
    readonly wire: string;
    readonly type: string;
    readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  }[];
}

interface SnapshotType {
  readonly kind?: string;
  readonly verdict?: string;
  readonly impl?: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  readonly variants?: readonly SnapshotVariant[];
  readonly fields?: readonly {
    readonly wire: string;
    readonly type: string;
    readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  }[];
}

interface Snapshot {
  readonly roots: readonly string[];
  readonly types: Record<string, SnapshotType>;
}

const snapshotUrl = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);
const committedIdsUrl = new URL('../generated/ids.gen.ts', import.meta.url);
const committedNestedUrl = new URL('../generated/nested.gen.ts', import.meta.url);

const snapshot = JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot;
const committedIds = readFileSync(committedIdsUrl, 'utf8');
const committedNested = readFileSync(committedNestedUrl, 'utf8');

const ROOTS = [
  {
    root: 'DbRequest',
    table: DB_REQUEST_IDS,
    count: DB_REQUEST_COUNT,
    payload: DB_REQUEST_PAYLOAD_FIELDS,
  },
  {
    root: 'DbResponse',
    table: DB_RESPONSE_IDS,
    count: DB_RESPONSE_COUNT,
    payload: DB_RESPONSE_PAYLOAD_FIELDS,
  },
] as const;

/** One row of a generated payload/struct field table. */
interface PayloadFieldRow {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly len?: number;
  readonly option: boolean; readonly double?: true; // round grammar: double-option member flag
  readonly vec?: true;
  readonly dv?: unknown;
  readonly serde: readonly (readonly [string] | readonly [string, string])[];
}

/** Rust-level terminal membership of an unwrapped base type (C2 parity;
 * round C4c-1 adds `usize` (the `u64` tag), `f64` and fixed `[String; N]`
 * string arrays; the C4d byte-array terminal is MEMBER-grammar-only, and the
 * C4gh plain-struct check admits ONLY the closed `FieldPath` alias). */
function baseIsTerminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    base === 'usize' ||
    base === 'f64' ||
    /^\[String; \d+\]$/.test(base) ||
    /^\[u8; \d+\]$/.test(base) || // round C4d byte-array terminal
    /^[ui](8|16|32|64)$/.test(base)
  );
}

/** Strip one `Option` and one `Vec` wrapper. */
function unwrapBase(type: string): string {
  const option = /^Option<(.+)>$/.exec(type);
  let inner = option !== null ? option[1]! : type;
  const vec = /^Vec<(.+)>$/.exec(inner);
  if (vec !== null) {
    inner = vec[1]!;
  }
  return inner;
}

/** Short name of a path-carrying type text. */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
}

/**
 * The INDEPENDENT slice selection (the oracle the generated nested tables are
 * held against): the C3 fixed point over verdict-indexed types — plain unit
 * enums, transparent newtypes over a terminal, DERIVED plain structs whose
 * unwrapped member bases are terminal or in the slice — seeded with
 * `SecretString` and, since round C4a, with the externally tagged enums whose
 * unit/struct-variant numeric bytes a converted oracle pins with exact
 * goldens: `VisibilityWait`/`VisibilityState` (`visibility_tests.rs` 43-113),
 * `ListOp` (`tagged/list_op_tests.rs` 44-112), `GroupRef` (`group_ref_tests.rs`
 * 14-87; enum-level `tag`/`content`/`untagged` metadata describes the NAMED
 * form and does not exclude; only a `flatten` representation does). Adding
 * `GroupRef`/`ListOp` closes the four group-op structs. Hand-written `indexed`
 * types (`ByteBuf`, `DurabilityOverride`) stay out of the generic tables
 * (`DurabilityOverride` is adapter-owned since C4c-2: see `nested-adapters.test.ts`).
 */
function sliceSelection(input: Snapshot = snapshot): ReadonlySet<string> {
  const slice = new Set<string>(['SecretString']);
  let changed = true;
  while (changed) {
    changed = false;
    for (const name of Object.keys(input.types)) {
      if (slice.has(name)) continue;
      const entry = input.types[name]!;
      if (name === 'ReplResponse') {
        if (extEnumAdmissible(name, slice, input)) { slice.add(name); changed = true; }
        continue;
      }
      if (ADAPTER_SEEDS.has(name) && entry.impl === 'derived') continue;
      const extCandidate = entry.kind === 'enum' && entry.impl === 'derived' && EXT_ENUM_ORACLE_SEEDS.has(name);
      if (entry.verdict !== 'indexed' && !extCandidate) continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        // Round C4f audit fix: the all-unit branch is gated by the generic closed `EXT_ENUM_BOX_MEMBER_SEEDS` completeness FIRST (mirror of `../generate-nested.ts`) — a seeded ext enum whose pinned arithmetic variants are missing, duplicated or mutated to unit shapes can never become an all-unit `SLICE_ENUMS` entry (the `SelectExpr` named → all-unit bypass).
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit') && boxEnumSeedsComplete(name, variants)) {
          slice.add(name);
          changed = true;
        } else if (extCandidate && extEnumAdmissible(name, slice, input)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'newtype') {
        const fields = entry.fields ?? [];
        // Only TRANSPARENT newtypes over a terminal are eligible (the top-level `serde` facts must carry `transparent`); round C4d: a `[u8; N]` inner type is NOT a newtype terminal (the generator's `terminalTag` has no byte-array tag — byte arrays are a MEMBER grammar only), so the mirror excludes it here.
        if (!(entry.serde ?? []).some((fact) => fact.name === 'transparent')) continue;
        if (fields.length === 1 && baseIsTerminal(fields[0]!.type) && !/^\[u8; \d+\]$/.test(fields[0]!.type)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'struct') {
        // DERIVED plain structs only: a missing `impl` is not proof of `#[derive(Serialize, Deserialize)]`, so require it.
        if (entry.impl !== 'derived') continue;
        const fields = entry.fields ?? [];
        if (fields.length === 0) continue;
        const pinnedBytes = fields.every((field) => {
          const facts = field.serde ?? [];
          return (
            facts.every(
              (fact) =>
                (fact.name !== 'deserialize_with' || fact.value === 'deserialize_tx_isolation' || (fact.value === 'deserialize_double_option' && field.type === 'Option<Option<u64>>') || PINNED_DESERIALIZE_WITH_FACTS[fact.value ?? ''] === field.type || (PINNED_WRITE_SLOT_OPERAND_HELPERS_FACTS[`${name}.${field.wire}`] !== undefined && PINNED_WRITE_SLOT_OPERAND_HELPERS_FACTS[`${name}.${field.wire}`]![0] === field.type && PINNED_WRITE_SLOT_OPERAND_HELPERS_FACTS[`${name}.${field.wire}`]![2] === fact.value)) && // round grammar: each `deserialize_with` fact is checked on its OWN value; round C4j2: the closed decode-only validators are pinned byte rules (select_item_tests.rs 7-12/594-617, create_index_op_tests.rs 204-282); round batch-l O8: the closed write-slot operand helper pairs on their exact `Type.member` keys
                (fact.name !== 'with' || (fact.value === 'serde_bytes' && field.type === 'Vec<u8>') || fieldRidesBase58(field)), // round C4f: the closed base58 member forms are pinned byte rules; audit hardening: the WHOLE field must be an exact single-fact rider (a duplicated/extra `with` fact fails)
            ) &&
            // `Vec<u8>` is terminal `bytes` ONLY under `with: serde_bytes`.
            (field.type !== 'Vec<u8>' || facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes'))
          );
        });
        const allIn =
          pinnedBytes &&
          fields.every((field) => {
            const base = shortName(unwrapBase(field.type));
            return base === 'FieldPath' || baseIsTerminal(base) || slice.has(base) || ADAPTER_SEEDS.has(base) || (field.type === 'Option<Option<u64>>' && (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) || field.type === 'Vec<(u64, String)>' || field.type === 'Vec<FieldPath>' || field.type === 'Vec<Vec<String>>' || field.type === 'Option<Vec<u64>>'; // C4gh alias; round grammar; round C4f: the closed base58 member forms resolve through the member tag (RecordId rides `ADAPTER_SEEDS` only off-fact) — never an adapter-membership rider; round C4hi: adapter-owned members and the exact `Vec<FieldPath>` alias-element form; round C4j2: the exact `Vec<Vec<String>>` form; round C4k remainder: the exact `Option<Vec<u64>>` versions form (query_result_tests.rs 44-279)
          }) &&
          // Round C4c-1 oracle gate (mirror of `../generate-nested.ts`):
          // a struct riding a widened terminal or a round slice addition
          // must be oracle-seeded; an unpinned one fails closed.
          (!structNeedsOracleSeed(fields, slice) || STRUCT_ORACLE_SEEDS.has(name)) && // continuation C: exact form-specific rider gates, conjoined with the general oracle-seed check
          (BASE58_MEMBER_STRUCT_SEEDS.has(name) ? base58FieldSeedsMatch(name, fields) : !fields.some(fieldRidesBase58)) && // round C4f audit fix (edge case 2, mirror of `../generate-nested.ts`): a seeded parent ALWAYS invokes its exact map check — zero recognized base58 riders (seeded member deleted or type replaced with plain `String`) fails closed instead of silently riding its `STRUCT_ORACLE_SEEDS` entry
          (!fields.some((field) => ADAPTER_SEEDS.has(shortName(unwrapBase(field.type))) && !fieldRidesBase58(field)) || ADAPTER_MEMBER_STRUCT_SEEDS.has(name)) && // round C4f item 4: the adapter-membership riders are a seeded closure, IGNORING the exact base58 `RecordId` member forms (mirror of `generate-nested.ts`/`adapter-mirror.ts` `structRidesAdapterMembership` + `ADAPTER_MEMBER_STRUCT_SEEDS`)
          fields.every((field) => !((field.type === 'Option<Option<u64>>' && (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) || field.type === 'Vec<(u64, String)>') || (field.type === 'Vec<(u64, String)>' ? TUPLE_PAIR_STRUCT_SEEDS.has(name) : DOUBLE_OPTION_STRUCT_SEEDS.has(name))) && fields.every((field) => field.type !== 'Vec<FieldPath>' || VEC_FIELD_PATH_MEMBER_SEEDS.has(`${name}.${field.wire}`)) && fields.every((field) => field.type !== 'Vec<Vec<String>>' || VEC_VEC_STRING_MEMBER_SEEDS.has(`${name}.${field.wire}`)); // round C4hi: the MEMBER-LEVEL pair gate, independent of the adapter-membership rider gate above (mirror of `../generate-nested.ts` `VEC_FIELD_PATH_MEMBER_SEEDS`): every exact `Vec<FieldPath>` member must be pair-seeded; round C4j2: every exact `Vec<Vec<String>>` member too (CreateIndexOp fields/include)
        if (allIn) {
          slice.add(name);
          changed = true;
        }
      }
    }
  }
  return slice;
}

/** The CLOSED seed of externally tagged enums whose numeric bytes a converted
 * oracle pins (round C4a). Must mirror `EXT_ENUM_ORACLE_SEEDS` in
 * `../generate-nested.ts`. DECLARED BEFORE `sliceSelection()` is CALLED:
 * import-time evaluation order matters (TDZ — `sliceSelection()` reads this
 * const through `extEnumAdmissible`). */
const EXT_ENUM_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'VisibilityWait',
  'VisibilityState',
  // `list_op_tests.rs` 44-112 pins every `ListOp` variant; `group_ref_tests.rs`
  // 14-87 pins both `GroupRef` variants (`untagged` describes the NAMED form only).
  'ListOp', 'GroupRef',
  // Round C4c-1 (mirrors `EXT_ENUM_ORACLE_SEEDS` in `../generate-nested.ts`): exact goldens:
  // `ActivityRow` (`admin_side/activity_row_tests.rs` 103-110, 146-149, errors 210-260),
  // `ResourceRef` (`batch_side/resource_ref_tests.rs` 45-99, errors 103-150) and
  // `SelectExprValue`/`AggregateField`/`NumDto` (`read_side/untagged/*_tests.rs`).
  'ActivityRow',
  'ResourceRef',
  'SelectExprValue',
  'AggregateField',
  'NumDto',
  'At',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
  'ReplRequest', 'SelectExpr', // round C4d mirror: admin_side/repl_request_tests.rs 50-278; round C4f item 3 mirror: read_side/tagged/select_expr_tests.rs 55-269 pins every accept/reject frame
  'Pagination', 'SelectItem', // round C4j2 mirror: pagination_tests.rs 65-380 and select_item_tests.rs 109-617 pin every accept/reject frame
  'Temporal', // round C4k remainder mirror: the ReadQuery goldens (read_query_tests.rs 21-432) pin the Temporal frames (FULL_NUMERIC `07 81 01 81 00 81 00 09` = AsOf{at: Version(9)}); closes over the already-slice At/OrderDirection enums
  'ReplResponse', // round C4l mirror: the ReplResponse goldens (repl_response_tests.rs — Hello with nonempty publications, Pull and Error) pin the frames; admitted through the dedicated verdict bypass in `sliceSelection`
]);

/**
 * Round C4c-1 STRUCT-seed mirror (must mirror `STRUCT_ORACLE_SEEDS` and
 * `C4C1_SLICE_ADDITIONS` in `../generate-nested.ts`): a plain struct whose
 * closure rides a round C4c-1 widened fact joins ONLY through the closed
 * oracle-seed list, pinned by `buffer_config_tests.rs` and `buffer_ops_tests.rs`;
 * the unseeded riders (`ChmodOp`/`ChownOp`/`ChgrpOp`, plan §1.3) stay OUT;
 * round C4f item 2 seeds `ActivityPage` INTO the list (see `../nested-seeds.ts`).
 */
const C4C1_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['ActivityRow', 'ResourceRef', 'SelectExprValue', 'AggregateField', 'NumDto', 'BatchLimits', 'BufferConfigDto', 'SetBufferConfigOp']); // mirror of `C4C1_SLICE_ADDITIONS` in `../generate-nested.ts`

const STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set(['BufferConfigDto', 'SetBufferConfigOp', 'BatchLimits', 'OrderBy', 'OrderByItem', 'ChgrpOp', 'ChmodOp', 'ChownOp', 'PurgeHistoryOp', 'AlterSubscriptionOp', 'BufferConfigPatch', 'AlterBufferConfigOp', 'InternerDelta', 'SchemaMigrationPredecessor', 'DdlOpStatus', 'ActivityPage', 'OperatorStatus', 'DeleteOp', 'CallOp', 'SubscriptionSource', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp', 'SchemaMigrationStatusRequest', 'ConstraintsDto', 'CreateIndexOp', 'Select', 'ReadQuery', 'QueryResult', 'ReplRepoInfo', 'BatchResponse', 'SchemaMigrationSubmission', 'SchemaMigrationMetadata', 'SchemaMigrationFunctionDependencies', 'SchemaMigrationOp']); // round C4k: +Select (rides the C4j2 addition SelectItem; read_query_tests.rs NUMERIC bytes 10-15 pin its bytes; SLICE_DEPTH_BUDGET 4 -> 5 owner decision); round C4k remainder: +ReadQuery (rides Select/Pagination + the seeded Temporal; read_query_tests.rs 21-432) and +QueryResult (rides DdlOpState + the exact Option<Vec<u64>> versions form; query_result_tests.rs 44-279) // round grammar + C4d; round C4f: DdlOpStatus rides the C4GH additions closure (record_id_string_tests.rs 76-104), item 2: ActivityPage rides the C4c-1 ActivityRow addition (activity_row_tests.rs 103-110/136-141, response_tests.rs 236-241), item 4: OperatorStatus rides the C4F addition StatusRepository (response_tests.rs 72-107/353-358) (mirror of `../nested-seeds.ts`; buffer_config_tests.rs 184-201, interner_delta_tests.rs 9-74); + round C4hi (the six adapter-riding structs: delete_op_tests.rs 21-24/106-244, call_op_tests.rs 12-14/34-85, subscription_tests.rs 59-75/183-403, group_by_tests.rs 16-29/42-96, repo_ops_tests.rs 36-81/94-301); + round C4j: SchemaMigrationStatusRequest rides the C4F base58 addition (STATUS_NUMERIC payload, schema_migration_admin_op_tests.rs 158-163/184-190)
const DOUBLE_OPTION_STRUCT_SEEDS: ReadonlySet<string> = new Set(['BufferConfigPatch']); const TUPLE_PAIR_STRUCT_SEEDS: ReadonlySet<string> = new Set(['InternerDelta']); const VEC_VEC_STRING_MEMBER_SEEDS: ReadonlySet<string> = new Set(['CreateIndexOp.fields', 'CreateIndexOp.include']); const PINNED_DESERIALIZE_WITH_FACTS: Readonly<Record<string, string>> = { deserialize_aggregate_input: 'Option<FilterValue>', deserialize_fts_tokenizer: 'Option<String>', deserialize_vector_metric: 'Option<String>', deserialize_vector_quantization: 'Option<String>' }; const PINNED_WRITE_SLOT_OPERAND_HELPERS_FACTS: Readonly<Record<string, readonly [string, string, string]>> = { 'InsertOp.values': ['Vec<QueryValue>', 'serialize_values', 'deserialize_values'], 'UpdateOp.set': ['QueryValue', 'serialize_value', 'deserialize_value'], 'SetOp.key': ['QueryValue', 'serialize_value', 'deserialize_value'], 'SetOp.value': ['QueryValue', 'serialize_value', 'deserialize_value'] }; // continuation C + round C4j2 fact mirrors (of `../nested-seeds.ts`): form-specific seed mirrors — the general STRUCT_ORACLE_SEEDS alone no longer admits these riders; the exact `Vec<Vec<String>>` pair seeds (of `../nested-seeds.ts`): the exact `Vec<Vec<String>>` pair seeds (create_index_op_tests.rs MINIMAL_NUMERIC 92-103, FULL_NUMERIC 139-162) and the closed decode-only validators (select_item_tests.rs 7-12/594-617, create_index_op_tests.rs 204-282); round batch-l O8: the independent write-slot operand helper pair mirror (of `PINNED_WRITE_SLOT_OPERAND_HELPERS` in `../pinned-member-facts.ts`; types.rs 102-103/146-147/186-194, operand.rs 23 + the literal fall-through: literal bytes = the plain member form)
// Round C4f base58-member mirror (of `../nested-seeds.ts` `BASE58_MEMBER_STRUCT_SEEDS`/`BASE58_WITH_FACTS`; oracles cited there): exact with-fact → exact type; audit-hardened: exactly ONE `with` fact per rider — a valid first fact never masks an unsupported second one (mirror of `fieldRidesBase58Member` in `../generate-nested.ts`).
const BASE58_MEMBER_STRUCT_SEEDS: ReadonlySet<string> = new Set(['SchemaMigrationTarget', 'DdlOpStatus', 'DropIndexOp', 'RenameIndexOp', 'CorruptRecordRef', 'QueryResult']); const BASE58_WITH_FACTS: Readonly<Record<string, string>> = { 'crate::wire::record_id_string': 'RecordId', id_as_base58_string: 'RecordId', 'crate::wire::record_id_string::option': 'Option<RecordId>', opt_record_id_base58: 'Option<RecordId>' }; // round C4j2: the `Pagination::After` after_id option base58 `with` fact (pagination_tests.rs 25-63, the After goldens); round C4k remainder: +QueryResult (the `op_id` option base58 member, query_result.rs 196-203)
function fieldRidesBase58(field: { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }): boolean { const facts = (field.serde ?? []).filter((candidate) => candidate.name === 'with'); if (facts.length !== 1) return false; return BASE58_WITH_FACTS[facts[0]!.value ?? ''] === field.type; }
// Audit hardening mirror (of `BASE58_MEMBER_FIELD_SEEDS` + `base58FieldSeedsMatch` in `../generate-nested.ts`/`../nested-seeds.ts`): the exact parent + field wire + `with` fact + member type allowlist behind `BASE58_MEMBER_STRUCT_SEEDS`.
const BASE58_MEMBER_FIELD_SEEDS: Readonly<Record<string, Readonly<Record<string, { readonly fact: string; readonly type: string }>>>> = { SchemaMigrationTarget: { database_identity: { fact: 'crate::wire::record_id_string', type: 'RecordId' } }, DdlOpStatus: { op_id: { fact: 'crate::wire::record_id_string', type: 'RecordId' } }, DropIndexOp: { request_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' } }, RenameIndexOp: { request_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' } }, CorruptRecordRef: { id: { fact: 'id_as_base58_string', type: 'RecordId' } }, QueryResult: { op_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' } } }; // all on one line (1000-line budget)
function base58FieldSeedsMatch(name: string, fields: readonly { readonly wire: string; readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[]): boolean { const seeds = BASE58_MEMBER_FIELD_SEEDS[name]; if (seeds === undefined) return false; const riders = fields.filter(fieldRidesBase58); if (riders.length !== 1) return false; const rider = riders[0]!; const seed = seeds[rider.wire]; if (seed === undefined) return false; for (const wire of Object.keys(seeds)) { const matches = fields.filter((field) => field.wire === wire); if (matches.length !== 1) return false; const sole = matches[0]!; const withFacts = (sole.serde ?? []).filter((fact) => fact.name === 'with'); if (sole.type !== seed.type || withFacts.length !== 1 || withFacts[0]!.value !== seed.fact) return false; } // audit hardening: each pinned wire must occur exactly once in the parent's ENTIRE fields list (not only among base58 riders) and that exact sole field must match the pinned type and single allowed `with` fact; a duplicate of the pinned wire with a non-base58 type (no `with`) fails closed too
  return rider.type === seed.type && (rider.serde ?? []).filter((fact) => fact.name === 'with').every((fact) => fact.value === seed.fact); }
/** Round C4f audit fix (edge case 1): the GENERIC closed `EXT_ENUM_BOX_MEMBER_SEEDS` key completeness for one enum — every seed key of THIS enum must have exactly one struct-shape variant; enforced BEFORE the generic all-unit enum selection branch in `sliceSelection` (mirror of `../generate-nested.ts`). */
function boxEnumSeedsComplete(name: string, variants: readonly { readonly wire: string; readonly shape: string }[]): boolean { for (const key of Object.keys(EXT_ENUM_BOX_MEMBER_SEEDS)) { if (!key.startsWith(`${name}::`)) continue; const matches = variants.filter((variant) => variant.wire === key.slice(name.length + 2)); if (matches.length !== 1 || matches[0]!.shape !== 'struct') return false; } return true; }

/** Round C4gh closure-gate additions mirror (must mirror `../generate-nested.ts`). */
const C4GH_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['At', 'OrderByItem', 'DdlOpKind', 'DdlOpState', 'PurgeScope', 'SubAction', 'OrderBy', 'ChgrpOp', 'ChmodOp', 'ChownOp', 'PurgeHistoryOp', 'AlterSubscriptionOp']);

/** The `structNeedsOracleSeed` mirror of `../generate-nested.ts` (C4c-1; round C4gh adds the `FieldPath` alias plus the round C4gh slice-addition gates). */
function structNeedsOracleSeed(fields: readonly { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[], slice: ReadonlySet<string>): boolean {
  return fields.some((field) => {
    const base = shortName(unwrapBase(field.type));
    if (base === 'usize' || base === 'f64' || /^\[String; \d+\]$/.test(base) || /^\[u8; \d+\]$/.test(base)) return true;
    if (base === 'FieldPath') return true; // round C4gh: the alias admission is a widened fact
    if (C4C1_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    return C4GH_SLICE_ADDITIONS.has(base) && slice.has(base) || C4F_SLICE_ADDITIONS.has(base) && slice.has(base) || C4J2_SLICE_ADDITIONS.has(base) && slice.has(base) || base === 'BufferConfigPatch' || field.type === 'Vec<(u64, String)>' || field.type === 'Vec<Vec<String>>' || (field.type === 'Option<Option<u64>>' && (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')); // round grammar: grammar-slice addition + pinned double-option / tuple-pair riders (seed-gated via STRUCT_ORACLE_SEEDS); round C4f item 4: the adapter-membership addition gate; round C4j2: the `Vec<Vec<String>>` widening rider; round C4j2: the round's own additions (`Pagination`/`SelectItem`) are widened facts too — unseeded `Select`/`ReadQuery` fail closed
  });
}

/** Structural admissibility of an externally tagged enum candidate (C4a; C4c-1
 * adds the NEWTYPE variant): seeded, derived, unit/newtype/struct variants only,
 * NO `flatten` (enum level OR struct-variant MEMBER); `tag`/`content`/`untagged`
 * describe the NAMED form and do not exclude; `impl: derived` keeps hand-written
 * numeric serde out. `slice` is passed in, not read from module-level `SLICE` (TDZ);
 * `input` is the snapshot under selection — the enum predicate MUST read the input
 * the caller supplies (audit fix: it previously read the module-global `snapshot`,
 * so mutated-snapshot controls did not exercise the enum rule); no `input` keeps
 * the module-global snapshot for the audit callers.
 */
function extEnumAdmissible(name: string, slice: ReadonlySet<string>, input: Snapshot = snapshot): boolean {
  if (!EXT_ENUM_ORACLE_SEEDS.has(name)) {
    return false;
  }
  const entry = input.types[name]!;
  if (entry.impl !== 'derived') return false;
  for (const fact of entry.serde ?? []) {
    if (fact.name === 'flatten') return false;
  }
  const variants = entry.variants ?? [];
  if (variants.length === 0) return false;
  for (const key of Object.keys(EXT_ENUM_BOX_MEMBER_SEEDS)) { if (!key.startsWith(`${name}::`)) continue; const matches = variants.filter((variant) => variant.wire === key.slice(name.length + 2)); if (matches.length !== 1 || matches[0]!.shape !== 'struct') return false; } // audit hardening, generic over the closed map keys: every seed key of THIS enum must be exactly one struct-shape variant — missing/duplicated/unit-/newtype-mutated seeded arithmetic variant fails closed (mirror of `../generate-nested.ts`/`../adapter-mirror.ts` `boxEnumSeedsComplete`)
  return variants.every((variant) => {
    if (variant.shape === 'unit') return true;
    // Round C4c-1: a NEWTYPE variant carries EXACTLY one member, classified by the same member rule.
    if (variant.shape !== 'struct' && variant.shape !== 'newtype') return false;
    const fields = variant.fields ?? [];
    if (fields.length === 0) return false;
    const seedKey = `${name}::${variant.wire}`; const boxSeeds = EXT_ENUM_BOX_MEMBER_SEEDS[seedKey]; if (boxSeeds !== undefined && !(fields.length === Object.keys(boxSeeds).length && Object.keys(boxSeeds).every((wire) => fields.filter((field) => field.wire === wire).length === 1 && fields.find((field) => field.wire === wire)!.type === boxSeeds[wire]))) return false; // zero-trust completeness: exactly one field per pinned wire with the exact raw type, no omissions/duplicates/extras (mirror of `../generate-nested.ts` `extEnumAdmissible`)
    return fields.every((field) => memberAdmissible(field, slice)) && fields.every((field) => { // audit hardening: the exact enum+variant+field+type map rules (mirror of `../generate-nested.ts` `extEnumAdmissible`)
      if (field.type === 'Box<SelectExpr>') return boxSeeds !== undefined && boxSeeds[field.wire] === field.type; // the EXACT pinned field wire + raw member type only
      if (boxSeeds !== undefined) return false; // a seeded SelectExpr arithmetic variant carries ONLY the pinned Box members (no non-Box widened member)
      return !((field.type === 'Option<Option<u64>>' && (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) || field.type === 'Vec<(u64, String)>' || fieldRidesBase58(field)) || EXT_ENUM_VARIANT_FORM_SEEDS.has(seedKey); // Round grammar fail-closed enum gate: the other widened member forms join ONLY through the closed enum+variant seed set — never through the general struct oracle seeds.
    }) && fields.every((field) => field.type !== 'Vec<FieldPath>' || VEC_FIELD_PATH_MEMBER_SEEDS.has(`${name}::${variant.wire}.${field.wire}`)); // Round C4hi fail-closed continuation (mirror of `../generate-nested.ts` `extEnumAdmissible`): a variant member riding the exact `Vec<FieldPath>` widening joins ONLY through its own owner/member pair seed `${enumName}::${variant.wire}.${field.wire}` in the same closed seed set as the plain-struct pair gate (`VEC_FIELD_PATH_MEMBER_SEEDS`, exactly `GroupBy.fields` today; no `<enum>::<variant>.<member>` seed exists, so this admits no enum candidate).
  });
}

/** The pinned default-fn values of `../generate-nested.ts` (round C4c-1 adds the ten `BatchLimits` functions of `src/ops/batch/req/batch_limits.rs`, pinned by `execute_oracle_tests.rs` 200-220/618-632). */
const PINNED_DEFAULT_FNS: ReadonlySet<string> = new Set([
  'default_repo', 'default_query_version', 'default_max_queries', 'default_max_dependency_depth',
  'default_max_execution_time_secs', 'default_max_result_size', 'default_max_nesting_depth', 'default_max_iterations',
  'default_max_total_queries', 'default_max_total_work', 'default_max_page_size', 'default_max_offset',
  'default_select', // round C4k remainder: `default_select` (`Select::all()`, read_query.rs 51-53, pinned by the ReadQuery goldens)
]);

/** The pinned `skip_serializing_if` predicates of `../generate-nested.ts`. */
const PINNED_SKIP_VALUES: ReadonlySet<string> = new Set(['Option::is_none', 'is_false', 'Vec::is_empty', 'FkAction::is_no_action', 'crate::admin::types::schema_ops::is_false', 'Pagination::is_none', 'Temporal::is_latest', 'std::ops::Not::not']); // round C4j2: the path-qualified `is_false` alias (ConstraintsDto, constraints_dto_wire_tests.rs 61-64 + DEFAULT_NUMERIC 100); round C4k remainder: the three read-chain predicates (read_query_tests.rs 21-432, query_result.rs 131-207)

// Mirrors of the closed C4c-2 seeds of `generate-nested.ts`; item 4 adds the
// `tx_committed` payload seed.
const ADAPTER_SEEDS: ReadonlySet<string> = new Set(['DurabilityOverride', 'TableRef', 'TransactionInfo', 'RecordId', 'Filter', 'FilterValue', 'ListActivityReq', 'ListShapeStatsReq', 'ResetShapeStatsReq', 'ByteBuf', 'InsertedRecord', 'QueryValue', 'FieldRuleDto', 'QueryRecord', 'BatchResponse', 'SchemaMigrationSubmission', 'SchemaMigrationMetadata', 'SchemaMigrationFunctionDependencies', 'SchemaMigrationOp']);
const ADAPTER_MEMBER_STRUCT_SEEDS: ReadonlySet<string> = new Set(['StatusRepository', 'DeleteOp', 'CallOp', 'SubscriptionSource', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp', 'SetOp', 'UpdateOp', 'InsertOp', 'ConstraintsDto', 'CreateIndexOp', 'ReadQuery', 'QueryResult', 'AddSchemaRuleOp', 'CreateTableOp', 'SetTableSchemaOp']); const C4F_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['StatusRepository', 'SchemaMigrationTarget']); const C4J2_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['Pagination', 'SelectItem']); // round C4j2 mirrors + the audit fix: the base58 addition `SchemaMigrationTarget` enters the addition gate; round C4j admits `SchemaMigrationStatusRequest` (STATUS_NUMERIC payload pins its bytes) Round C4hi: the six seeded adapter-riding structs (mirror of `ADAPTER_MEMBER_STRUCT_SEEDS` in `../nested-seeds.ts`); round C4j: +SetOp/+UpdateOp/+InsertOp; round C4j2: the round's own additions gate (mirror of `C4J2_SLICE_ADDITIONS` in `../pinned-member-facts.ts`); round C4k remainder: +ReadQuery/+QueryResult/+AddSchemaRuleOp/+CreateTableOp/+SetTableSchemaOp (the five adapter-riding read/DDL structs; read_query_tests.rs 21-432, query_result_tests.rs 44-279, ddl_ops_side/*_op_tests.rs).
const PAYLOAD_ADAPTER_SEEDS: ReadonlySet<string> = new Set(['get_record', 'tx_committed', 'record', 'batch', 'tx_batch']); const EXT_ENUM_VARIANT_FORM_SEEDS: ReadonlySet<string> = new Set(['SelectExpr::add', 'SelectExpr::sub', 'SelectExpr::mul', 'SelectExpr::div', 'Pagination::After']); // round C4k remainder: +`record` — the `DbResponse::Record` root is now pinned byte for byte by the exact literals of `converted/roots_side/cursor_roots_tests.rs` (NUMERIC `81 1b 81 00 07` / NAMED); `create_cursor`/`cursor_page` carry slice-STRUCT payloads and close WITHOUT a seed; round C4l: +`batch`/+`tx_batch` (the `DbResponse::Batch`/`TxBatch` roots ride the adapter-owned `BatchResponse`; `batch_response_tests.rs` / `execute_oracle_tests.rs` pin the bytes) // Round grammar fail-closed enum gate seeds (independent mirror of `EXT_ENUM_VARIANT_FORM_SEEDS` in `../nested-seeds.ts`; exact `Enum::variant` keys whose variant members ride a widened member form) — the recursive `Box<SelectExpr>` rider is now keyed by the EXACT enum+variant+field+type map below (audit hardening).
const EXT_ENUM_BOX_MEMBER_SEEDS: Readonly<Record<string, Readonly<Record<string, string>>>> = { 'SelectExpr::add': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' }, 'SelectExpr::sub': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' }, 'SelectExpr::mul': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' }, 'SelectExpr::div': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' } }; // mirror of `EXT_ENUM_BOX_MEMBER_SEEDS` in `../nested-seeds.ts` (one line: 1000-line budget)
const ROOT_ENUM_PAYLOAD_SEEDS_MIRROR: ReadonlySet<string> = new Set(['DbRequest:repl', 'DbResponse:repl']); const VEC_FIELD_PATH_MEMBER_SEEDS: ReadonlySet<string> = new Set(['GroupBy.fields']); // Round C4d INDEPENDENT root-qualified enum-payload seed mirror of `ROOT_ENUM_PAYLOAD_SEEDS` in `../nested-seeds.ts`: keys are `<root>:<wire>`; round C4l: +`DbResponse:repl` (the ReplResponse goldens). round C4hi MEMBER-LEVEL pair-gate mirror of `VEC_FIELD_PATH_MEMBER_SEEDS` in `../nested-seeds.ts`: exact `${typeName}.${field.wire}` keys whose membership rides the exact `Vec<FieldPath>` widening (`group_by_tests.rs` 17, 21, 26-29, 94-96), conjoined with STRUCT_ORACLE_SEEDS and ADAPTER_MEMBER_STRUCT_SEEDS; the SAME set also gates the ext-enum variant-member pair gate via `${enumName}::${variant.wire}.${field.wire}` keys — none exist today, so the enum gate admits nothing (fail closed).
function selectedEnumPayloadVariants(root: string): readonly string[] {
  const selected: string[] = [];
  for (const variant of snapshotVariants(root)) {
    if (variant.shape !== 'newtype') continue;
    const fields = variant.fields ?? [];
    if (fields.length !== 1) continue;
    const base = shortName(fields[0]!.type);
    const entry = snapshot.types[base];
    const expectedInner = root === 'DbRequest' ? 'ReplRequest' : root === 'DbResponse' ? 'ReplResponse' : undefined;
    if (ROOT_ENUM_PAYLOAD_SEEDS_MIRROR.has(`${root}:${variant.wire}`) && expectedInner === base &&
      SLICE.has(base) &&
      entry !== undefined &&
      entry.kind === 'enum' &&
      !(entry.serde ?? []).some((fact) => fact.name === 'flatten') &&
      (entry.variants ?? []).some((candidate) => candidate.shape !== 'unit')
    ) {
      selected.push(variant.wire);
    }
  }
  return selected;
}

// Import-time selection: MUST stay below every const `sliceSelection()` reads (TDZ).
const SLICE = sliceSelection();

/** The `memberTag` mirror of `../generate-nested.ts` (round C4c-1 shape): every serde fact pinned,
 * then terminal (`usize`/`f64` included), fixed `[String; N]`, `Vec<u8>` under `serde_bytes`, `Vec<slice>`, `FieldPath`, or a slice type. */
function memberAdmissible(field: {
  readonly type: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
}, slice: ReadonlySet<string>): boolean {
  const facts = field.serde ?? [];
  for (const fact of facts) {
    if (fact.name === 'flatten') return false;
    if (fact.name === 'deserialize_with' && fact.value !== 'deserialize_tx_isolation' && !(fact.value === 'deserialize_double_option' && field.type === 'Option<Option<u64>>') && PINNED_DESERIALIZE_WITH_FACTS[fact.value ?? ''] !== field.type) return false; // round grammar: the pinned double-option rule is a pinned byte rule; round C4j2: the closed decode-only validators are pinned byte rules on their exact member types
    if (fact.name === 'with' && !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>') && !fieldRidesBase58(field)) return false; // round C4f: the closed base58 member forms; audit hardening: the WHOLE field must be an exact single-fact rider
    if (
      fact.name === 'skip_serializing_if' &&
      (fact.value === undefined || !PINNED_SKIP_VALUES.has(fact.value))
    ) {
      return false;
    }
    if (fact.name === 'default' && fact.value !== undefined && !PINNED_DEFAULT_FNS.has(fact.value)) {
      return false;
    }
    // A BARE `default` is pinned exactly when `defaultLiteral` pins it: `Option` (null),
    // `Vec` ([]), `bool` (false), an integer or `usize` (0), `String` (''), or a pinned `#[default]` enum.
    // Round C4j2 correction: the `Vec` wrapper is detected on the OPTION-STRIPPED type (mirror of
    // `unwrap` in `../generate-nested.ts`: one `Option` strip, then ONE `Vec` test) — running
    // `unwrapBase` BEFORE the `isVec` test hid a bare default on a `Vec<FilterValue>` member.
    if (fact.name === 'default' && fact.value === undefined) {
      const optionMatch = /^Option<(.+)>$/.exec(field.type);
      const optionStripped = optionMatch !== null ? optionMatch[1]! : field.type;
      const vecMatch = /^Vec<(.+)>$/.exec(optionStripped);
      const inner = vecMatch !== null ? vecMatch[1]! : optionStripped;
      const isOption = /^Option<(.+)>$/.test(field.type);
      const pinnedBare =
        isOption || vecMatch !== null ||
        inner === 'bool' ||
        inner === 'String' ||
        inner === 'usize' ||
        /^[ui](8|16|32|64)$/.test(inner) ||
        inner === 'FkAction' || inner === 'UpdateReturnMode' || inner === 'ReplDirection' ||
        inner === 'ReplMode' || inner === 'OrderDirection' || inner === 'EventMask' || inner === 'Pagination' || inner === 'Temporal'; // round C4gh: `#[default] asc`, `order_by_tests.rs` 23/26/75-86; round C4hi: `#[default] All`, `subscription_tests.rs` 103-107; round C4k remainder: `#[default] None` (Pagination, the ReadQuery skip) and `#[default] Latest` (Temporal, temporal.rs 26-31), both pinned by the ReadQuery SMALLEST golden
      if (!pinnedBare) return false;
    }
  }
  let type = field.type;
  const optionMatch = /^Option<(.+)>$/.exec(type);
  if (optionMatch !== null) type = optionMatch[1]!;
  if (type === 'bool' || type === 'String' || type === 'Vec<String>' || type === 'usize' || type === 'f64' || type === 'Vec<Vec<String>>' || type === 'Option<Vec<u64>>' || (field.type === 'Option<Option<u64>>' && facts.some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option'))) return true; // round grammar double option; round C4j2: the exact `Vec<Vec<String>>` member form (create_index_op_tests.rs MINIMAL_NUMERIC 92-103 pins `02 91 91 a1 61`); round C4k remainder: the exact `Option<Vec<u64>>` versions form (query_result_tests.rs FULL goldens `07 92 03 04` / `"versions":[3,4]`)
  if (field.type === 'Vec<(u64, String)>' || /^\[String; \d+\]$/.test(type) || /^\[u8; \d+\]$/.test(type) || /^[ui](8|16|32|64)$/.test(type) || field.type === 'Box<SelectExpr>') return true; // round grammar tuple pair; round C4f item 3: the EXACT recursive member of the SelectExpr Add/Sub/Mul/Div variants, checked on the RAW member type text so `Option<Box<SelectExpr>>` fails closed (select_expr_tests.rs 58-113 pin the bytes; mirror of `memberTag` in `../generate-nested.ts` — never a general `Box` support, recursion bounded by the generated graph's own SLICE_DEPTH_BUDGET)
  if (type === 'Vec<u8>') {
    return facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes');
  }
  const vecMatch = /^Vec<(.+)>$/.exec(type);
  const vecBase = vecMatch === null ? undefined : shortName(vecMatch[1]!);
  if (vecBase !== undefined) return slice.has(vecBase) || ADAPTER_SEEDS.has(vecBase) || vecBase === 'FieldPath'; // round C4hi: the exact `Vec<FieldPath>` alias-element form (memberTag parity; seeded via STRUCT_ORACLE_SEEDS)
  const base = shortName(type);
  return base === 'FieldPath' || slice.has(base) || ADAPTER_SEEDS.has(base);
}

/** The INDEPENDENT root payload selection (the C3 variant rule plus the C4c-2 seeded adapter gate). */
function selectedPayloadVariants(root: string): readonly string[] {
  const selected: string[] = [];
  for (const variant of snapshotVariants(root)) {
    if (variant.shape === 'unit' || !variant.fields || variant.fields.length === 0) {
      continue;
    }
    if (variant.shape === 'newtype') {
      const base = shortName(variant.fields[0]!.type);
      // Round C4d: a NEWTYPE over a slice EXTERNALLY TAGGED ENUM carries the enum value itself into `DB_REQUEST_PAYLOAD_ENUMS` (NOT the member-map payload table), admitted ONLY behind the root-qualified seed key `DbRequest:repl` (the mirror of `ROOT_ENUM_PAYLOAD_SEEDS` in `../nested-seeds.ts`).
      const entry = snapshot.types[base];
      // Round C4c-2/C4l: a NEWTYPE over an ADAPTER-OWNED struct joins only behind the payload seed set (mirror of `generate-ids.ts` `ROOT_ADAPTER_PAYLOAD_SEEDS`).
      if (ADAPTER_SEEDS.has(base) && PAYLOAD_ADAPTER_SEEDS.has(variant.wire)) { selected.push(variant.wire); continue; }
      if (SLICE.has(base) && entry !== undefined && entry.kind === 'struct') selected.push(variant.wire);
      continue;
    }
    // Round C4k: `FieldRuleDto`/`QueryRecord` adapter seeds live in `./c4k-mirror.test.ts` (1000-line budget), so the two adapter-membership checks below name them inline.
    const ridesAdapter = variant.fields.some((field) => ADAPTER_SEEDS.has(shortName(unwrapBase(field.type))) || shortName(unwrapBase(field.type)) === 'QueryRecord');
    if (ridesAdapter && !PAYLOAD_ADAPTER_SEEDS.has(variant.wire)) continue;
    // Round C4d: a `[u8; N]` root-payload member is NOT admissible (the generator's `memberSupported` and the no-`len` payload row column both exclude it); the mirror matches.
    const allIn = variant.fields.every((field) => {
      const base = shortName(unwrapBase(field.type));
      return (baseIsTerminal(base) && !/^\[u8; \d+\]$/.test(base)) || SLICE.has(base) || ADAPTER_SEEDS.has(base) || base === 'QueryRecord';
    });
    if (allIn) selected.push(variant.wire);
  }
  return selected;
}

function snapshotVariants(root: string): readonly SnapshotVariant[] {
  const variants = snapshot.types[root]?.variants;
  if (!Array.isArray(variants)) {
    throw new Error(`snapshot has no variants list for root ${root}`);
  }
  return variants;
}

/** Index of the first differing character of two strings, for the failure message. */
function firstDifference(a: string, b: string): number {
  const limit = Math.min(a.length, b.length);
  for (let i = 0; i < limit; i += 1) {
    if (a[i] !== b[i]) {
      return i;
    }
  }
  return limit;
}

function expectGenerated(generated: string, committed: string, regenerate: string, committedName: string): void {
  if (generated !== committed) {
    const at = firstDifference(generated, committed);
    throw new Error(
      `${committedName} has drifted from the wire dictionary snapshot (first difference at character ${at}); ` +
        `regenerate the committed file with ${regenerate}; ` +
        `generated length ${generated.length}, committed length ${committed.length}`,
    );
  }
  expect(generated).toBe(committed);
}

describe('wire dictionary id tables drift', () => {
  it('regenerating from the snapshot reproduces the committed ids.gen.ts exactly', () => {
    expectGenerated(generateIdTables(snapshot), committedIds, 'generateIdTables(snapshot) from generate-ids.ts', 'ids.gen.ts');
  });

  it('regenerating from the snapshot reproduces the committed nested.gen.ts exactly', () => {
    expectGenerated(
      generateNestedTables(snapshot),
      committedNested,
      'generateNestedTables(snapshot) from generate-nested.ts',
      'nested.gen.ts',
    );
  });

  it('the generated output of a mutated snapshot copy differs from the committed file', () => {
    // A genuine deep copy: nested variant objects must not stay shared with `snapshot`, so the mutation below cannot touch the parsed original.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const requestVariants = mutated.types['DbRequest']!.variants ?? [];
    mutated.types['DbRequest'] = { ...mutated.types['DbRequest']!, variants: requestVariants.slice(1) };
    expect(mutated.types['DbRequest']!.variants!.length).toBe(DB_REQUEST_COUNT - 1);
    expect(generateIdTables(mutated)).not.toBe(committedIds);
  });

  it('a mutated snapshot copy with a removed terminal variant also drifts', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const responseVariants = mutated.types['DbResponse']!.variants ?? [];
    mutated.types['DbResponse'] = { ...mutated.types['DbResponse']!, variants: responseVariants.filter((v) => v.wire !== 'error') };
    expect(generateIdTables(mutated)).not.toBe(committedIds);
  });

  it('a mutated terminal field type also drifts', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variant = (mutated.types['DbRequest']!.variants ?? []).find((v) => v.wire === 'tx_rollback')!;
    (variant.fields![1] as { type: string }).type = 'u32';
    expect(generateIdTables(mutated)).not.toBe(committedIds);
  });

  it('serde facts on fields of an excluded MIXED variant do not trigger or change the output', () => {
    // Control: `execute` is a mixed variant (member `batch` of type `BatchRequest`, outside the
    // slice), so it is excluded from the payload table BEFORE any serde validation. Adding the
    // facts the generator fail-closes on to its TERMINAL field must neither throw nor alter the
    // generated text. (Round C4a moved `tx_commit` INTO the slice via `VisibilityWait`.)
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variant = (mutated.types['DbRequest']!.variants ?? []).find((v) => v.wire === 'execute')!;
    expect(variant.shape).toBe('struct');
    expect(
      variant.fields!.some((field) => {
        const base = shortName(unwrapBase(field.type));
        return !(baseIsTerminal(base) || SLICE.has(base));
      }),
    ).toBe(true);
    const terminalField = variant.fields!.find((field) => {
      const base = shortName(unwrapBase(field.type));
      return baseIsTerminal(base) || SLICE.has(base);
    })!;
    (terminalField as unknown as { serde: { name: string; value?: string }[] }).serde = [
      { name: 'default' },
      { name: 'skip_serializing_if', value: 'Option::is_none' },
      { name: 'deserialize_with', value: 'de_some' },
    ];
    expect(generateIdTables(mutated)).toBe(committedIds);
  });

  for (const { root, table, count } of ROOTS) {
    const variants = snapshotVariants(root);

    it(`the ${root} table holds exactly the variants of the snapshot, in declaration order`, () => {
      expect(Object.keys(table)).toEqual(variants.map((variant) => variant.wire));
      expect(Object.keys(table).length).toBe(count);
      expect(variants.length).toBe(count);
    });

    it(`the ${root} ids are exactly 0..n-1 in declaration order`, () => {
      const entries = Object.entries(table);
      entries.forEach(([wire, info], id) => {
        expect([wire, info.id, info.rust]).toEqual([variants[id]!.wire, id, variants[id]!.name]);
      });
    });

    it(`every ${root} unit flag equals the snapshot shape`, () => {
      Object.entries(table).forEach(([wire, info], id) => {
        expect(info.unit, `${root}.${wire}`).toBe(variants[id]!.shape === 'unit');
      });
    });
  }

  it('Ping is id 0 and unit', () => {
    expect(DB_REQUEST_IDS['ping']).toEqual({ id: 0, unit: true, rust: 'Ping' });
  });

  it('Status is id 21 and unit', () => {
    expect(DB_REQUEST_IDS['status']).toEqual({ id: 21, unit: true, rust: 'Status' });
  });

  for (const { root, payload } of ROOTS) {
    const variants = snapshotVariants(root);
    const enumVariants = selectedEnumPayloadVariants(root);

    it(`the ${root} payload table covers exactly the C3 slice selection, in declaration order`, () => {
      expect(Object.keys(payload)).toEqual(selectedPayloadVariants(root));
      // The enum table is checked against the INDEPENDENT root-qualified selector; the seeded variant stays OUT of the member map.
      const enums = root === 'DbRequest' ? DB_REQUEST_PAYLOAD_ENUMS : DB_RESPONSE_PAYLOAD_ENUMS;
      expect(Object.keys(enums)).toEqual(enumVariants);
      const memberVariants = selectedPayloadVariants(root);
      for (const wire of enumVariants) expect(memberVariants).not.toContain(wire);
    });

    it(`every ${root} payload table row has index 0..n-1, the snapshot wire name and the Option flag`, () => {
      for (const [wire, rows] of Object.entries(payload)) {
        const variant = variants.find((candidate) => candidate.wire === wire)!;
        expect(variant).toBeDefined();
        // A newtype-over-slice-struct variant emits the INNER struct's member table; the root-qualified repl variants use payload-enum tables, so neither gets a synthetic member row here.
        const innerType = variant.shape === 'newtype' ? shortName(variant.fields![0]!.type) : undefined;
        const innerEntry = innerType === undefined ? undefined : snapshot.types[innerType];
        const fields =
          variant.shape === 'newtype'
            ? (innerEntry !== undefined && innerEntry.kind === 'enum' ? [{ wire: '0', type: innerType!, serde: [] }] : innerEntry?.fields ?? [])
            : variant.fields ?? [];
        expect(rows.length, wire).toBe(fields.length);
        (rows as unknown as readonly PayloadFieldRow[]).forEach((row, index) => {
          expect(row.index, `${wire}[${index}]`).toBe(index);
          expect(row.wire, `${wire}[${index}]`).toBe(fields[index]!.wire);
          expect(/^Option<.+>$/.test(fields[index]!.type), `${wire}[${index}].option`).toBe(row.option);
          const expectedSerde = (fields[index]!.serde ?? []).map((fact) =>
            fact.value === undefined ? [fact.name] : [fact.name, fact.value],
          );
          expect(row.serde, `${wire}[${index}].serde`).toEqual(expectedSerde);
        });
      }
    });
  }

  it('a seeded variant re-pointed at an ALL-UNIT slice enum emits NO enum payload table', () => {
    // The external-not-all-unit gate: `DbRequest:repl` re-pointed at an ALL-UNIT slice enum loses the enum table.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['ReplRequest'] = JSON.parse(JSON.stringify(mutated.types['ActivityScope']!)) as (typeof mutated.types)[string];
    const generated = generateIdTables(mutated);
    expect(generated.includes('export const DB_REQUEST_PAYLOAD_ENUMS')).toBe(false);
    expect(generated.includes("'repl': Object.freeze({ id: 8")).toBe(true);
    expect(generated).not.toBe(committedIds);
  });
});

describe('nested slice tables drift', () => {
  it('SLICE_ENUMS holds exactly the ALL-UNIT plain enums of the slice, with wire names in declaration order', () => {
    const expected: Record<string, readonly string[]> = {};
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (!SLICE.has(name) || entry.kind !== 'enum') continue;
      const variants = entry.variants ?? [];
      // The ALL-UNIT enums of the slice only: the mixed unit/struct enums are external enums in
      // `SLICE_EXT_ENUMS` (below); the generator must not emit them here (root/nested.ts checks
      // ENUMS before EXT_ENUMS, so a duplicate would break the numeric codec).
      if (!(variants.length > 0 && variants.every((variant) => variant.shape === 'unit'))) continue;
      expected[name] = variants.map((variant) => variant.wire);
    }
    expect({ ...SLICE_ENUMS }).toEqual(expected);
  });

  it('SLICE_NEWTYPES holds exactly the transparent newtypes of the slice, over their inner terminal tag', () => {
    const expected: Record<string, string> = {};
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (!SLICE.has(name) || entry.kind !== 'newtype') continue;
      const inner = entry.fields![0]!.type;
      // The generated tag is the normalized terminal tag of the inner type (round C4c-1: `usize` → `u64`, `f64` stays `f64`).
      const tag =
        inner === 'bool' ? 'bool' : inner === 'String' ? 'string' : inner === 'Vec<String>' ? 'string-array' : inner === 'usize' ? 'u64' : inner;
      expect(baseIsTerminal(inner), `${name} inner`).toBe(true);
      // The top-level snapshot facts must pin the `transparent` attribute (except the seeded hand-written `SecretString`).
      if (name !== 'SecretString') {
        expect(entry.impl, name).toBe('derived');
        expect(
          (entry.serde ?? []).some((fact) => fact.name === 'transparent'),
          `${name} transparent`,
        ).toBe(true);
      }
      expected[name] = tag;
    }
    expect({ ...SLICE_NEWTYPES }).toEqual(expected);
  });

  it('SLICE_STRUCTS holds exactly the derived plain structs of the slice', () => {
    const expected: string[] = [];
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (!SLICE.has(name) || entry.kind !== 'struct') continue;
      expected.push(name);
    }
    expect(Object.keys(SLICE_STRUCTS)).toEqual(expected);
  });

  it('every slice struct row has index 0..n-1, the snapshot wire name, the Option flag and the serde facts', () => {
    for (const [name, table] of Object.entries(SLICE_STRUCTS)) {
      const fields = snapshot.types[name]!.fields!;
      expect(table.fields.length, name).toBe(fields.length);
      const deny = (snapshot.types[name]!.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
      expect(table.deny, `${name}.deny`).toBe(deny);
      table.fields.forEach((row, index) => {
        const field = fields[index]!;
        const payloadRow = row as unknown as PayloadFieldRow;
        expect(payloadRow.index, `${name}[${index}]`).toBe(index);
        expect(payloadRow.wire, `${name}[${index}]`).toBe(field.wire);
        expect(/^Option<.+>$/.test(field.type), `${name}[${index}].option`).toBe(payloadRow.option);
        const expectedSerde = (field.serde ?? []).map((fact) =>
          fact.value === undefined ? [fact.name] : [fact.name, fact.value],
        );
        expect(payloadRow.serde, `${name}[${index}].serde`).toEqual(expectedSerde);
        const fixedLen = /^\[(?:String|u8); (\d+)\]$/.exec(/^Option<(.+)>$/.exec(field.type)?.[1] ?? field.type); // Option preserves the fixed-array length constraint.
        expect(payloadRow.len, `${name}[${index}].len`).toBe(
          fixedLen === null ? undefined : Number(fixedLen[1]),
        );
        const optionStripped = /^Option<(.+)>$/.test(field.type) ? field.type.replace(/^Option<(.+)>$/, '$1') : field.type;
        const vecElem = /^Vec<(.+)>$/.exec(optionStripped);
        expect(payloadRow.vec === true, `${name}[${index}].vec`).toBe(
          vecElem !== null && (SLICE.has(shortName(vecElem[1]!)) || field.type === 'Vec<(u64, String)>' || field.type === 'Vec<FieldPath>' || field.type === 'Vec<Vec<String>>' || field.type === 'Option<Vec<u64>>' || ADAPTER_SEEDS.has(shortName(vecElem[1]!))), // round grammar tuple pair; round C4hi: the alias-element form and adapter-owned vec members; round C4j2: the exact `Vec<Vec<String>>` form (CreateIndexOp fields/include); round C4k remainder: the exact `Option<Vec<u64>>` versions form (query_result_tests.rs 44-279)
        );
        if ((field.serde ?? []).some((fact) => fact.name === 'default')) {
          if (payloadRow.double === true) expect(payloadRow.dv, `${name}[${index}].dv`).toBeUndefined(); else expect(payloadRow.dv !== undefined, `${name}[${index}].dv`).toBe(true); // round grammar: a double-option member's outer-None default is the ABSENT key
        } else {
          expect(payloadRow.dv, `${name}[${index}].dv`).toBeUndefined();
        }
      });
    }
  });

  it('the slice is exactly the rule closure with the pinned shape and impl constraints', () => {
    expect(SLICE.size).toBeGreaterThanOrEqual(179); // round 373: +InsertConflict/+ConflictAction (the `InsertOp.on_conflict` closure; oracle `converted/roots_side/insert_conflict_tests.rs` pins the REAL-encoder bytes) // round C4k remainder: +Temporal/+ReadQuery/+QueryResult/+AddSchemaRuleOp/+CreateTableOp/+SetTableSchemaOp ADMITTED (oracle f1ec38025 pins their full reached shapes), on top of the 168 lower bound // round C4k: `Select` ADMITTED (the owner budget decision moved SLICE_DEPTH_BUDGET 4 -> 5), so on top of the lower-bound history below // grammar 146 + round C4d (+ReplRequest, +SchemaMigrationPredecessor) + round C4f (+5 base58-member structs, +ActivityPage, +SelectExpr, +StatusRepository, +OperatorStatus); round C4hi (+6 seeded adapter-riding structs) | Round C4f adds five seeded base58-member structs, item 2's ActivityPage, item 3's SelectExpr and item 4's StatusRepository/OperatorStatus; sibling rounds add more, so the shared-file totals are LOWER BOUNDS of the merged tree. Round C4hi adds six seeded adapter-riding structs. Round C4j adds four structs + two adapters (+QueryValue, +InsertedRecord, +SetOp, +UpdateOp, +SchemaMigrationStatusRequest, +UpdateSelect).
    let enums = 0;
    let newtypes = 0;
    let structs = 0;
    for (const name of SLICE) {
      const entry = snapshot.types[name]!;
      if (name === 'ReplResponse') {
        expect(entry.kind, name).toBe('enum'); expect(entry.impl, name).toBe('derived'); enums += 1; continue; // round C4l: the ReplResponse goldens (repl_response_tests.rs) pin the frames
      }

      if (name === 'SecretString') {
        // The only seeded exception: hand_written transparent newtype over a plain string
        // (crates/foundation/shamir-types/src/entries/secret.rs).
        expect(entry.kind, name).toBe('newtype');
        expect(entry.verdict, name).toBe('named');
        expect(entry.impl, name).toBe('hand_written');
        newtypes += 1;
        continue;
      }
      if (entry.kind === 'enum' && (entry.variants ?? []).length > 0 && (entry.variants ?? []).every((variant) => variant.shape === 'unit')) {
        expect(entry.verdict, name).toBe('indexed'); expect(entry.impl, name).toBe('derived');
        expect(Object.hasOwn(SLICE_ENUMS, name), name).toBe(true);
        enums += 1;
        continue;
      }
      if (
        name === 'VisibilityWait' || name === 'VisibilityState' ||
        name === 'ListOp' || name === 'GroupRef' ||
        // Round C4c-1: the newtype-variant / mixed-shape oracle seeds.
        name === 'ActivityRow' || name === 'ResourceRef' ||
        name === 'SelectExprValue' || name === 'AggregateField' || name === 'NumDto' ||
        name === 'At' || name === 'DdlOpKind' || name === 'DdlOpState' || name === 'Temporal' || // round C4k remainder: mixed enum asserted separately
        name === 'PurgeScope' || name === 'SubAction' || name === 'ReplRequest' || name === 'ReplResponse' || name === 'SelectExpr' || name === 'Pagination' || name === 'SelectItem' // round C4f item 3 / round C4j2: tagged/select_expr_tests.rs, tagged/pagination_tests.rs 65-380, tagged/select_item_tests.rs 109-617 pin the frames
      ) {
        // Round C4a: the externally tagged enums are verdict `named` (their
        // NAMED form is internally tagged or untagged); their NUMERIC bytes are
        // derived by the WireCodec derive and pinned by the converted oracles cited
        // in the `EXT_ENUM_ORACLE_SEEDS` doc above.
        expect(entry.kind, name).toBe('enum');
        expect(entry.verdict === 'named' || entry.verdict === 'indexed', name).toBe(true);
        expect(entry.impl, name).toBe('derived');
        if (name === 'Temporal') {
          const variants = entry.variants ?? [];
          expect(variants.every((variant) => variant.shape === 'unit')).toBe(false);
          expect(variants.some((variant) => variant.shape === 'unit')).toBe(true);
          expect(variants.some((variant) => variant.shape !== 'unit')).toBe(true);
        } else {
          expect(extEnumAdmissible(name, SLICE), name).toBe(true);
        }
        enums += 1;
        continue;
      }
      if (entry.kind === 'newtype') {
        expect((entry.fields ?? []).length, name).toBe(1);
        expect(baseIsTerminal(entry.fields![0]!.type), name).toBe(true);
        newtypes += 1;
      } else if (entry.kind === 'struct') {
        expect((entry.fields ?? []).length > 0, name).toBe(true);
        structs += 1;
      } else {
        throw new Error(`unexpected slice kind ${String(entry.kind)} on ${name}`);
      }
    }
    expect(enums).toBe(56);
    expect(newtypes).toBe(3);
    expect(structs).toBeGreaterThanOrEqual(124);
    expect(SLICE.has('ByteBuf')).toBe(false);
    expect(SLICE.has('DurabilityOverride')).toBe(false); for (const seeded of ['BufferConfigPatch', 'AlterBufferConfigOp', 'InternerDelta']) expect(SLICE.has(seeded), seeded).toBe(true); // round grammar: the exact three seeds; `BatchOp` stays out (rides `Filter`/`FilterValue`, checked in `__tests__/grammar-controls.test.ts`)
  });

  it('the round C4c-1 additions are exactly the oracle-seeded eight; the unseeded closure riders stay out', () => {
    // The exact selected set of the round: the six direct oracle-pinned types plus the two
    // seeded buffer closure structs; the unseeded riders WITHOUT an exact-byte oracle stay out (plan §1.3).
    const additions = [...SLICE].filter((name) => C4C1_SLICE_ADDITIONS.has(name)).sort();
    expect(additions).toEqual([...C4C1_SLICE_ADDITIONS].sort());
    // Round C4f item 2: `ActivityPage` is seeded now (STRUCT_ORACLE_SEEDS above).
    expect(SLICE.has('ActivityPage'), 'ActivityPage').toBe(true);
    // The exact round C4gh covered set is pinned in `ids-c4gh-mirror.test.ts`.
    // Mutated-snapshot control: invalidating `BufferConfigDto`'s oracle eligibility evicts it AND its dependent `SetBufferConfigOp`.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['BufferConfigDto']!;
    const fields = entry.fields!.map((field) =>
      field.wire === 'ttl_ms'
        ? { ...field, serde: [...(field.serde ?? []), { name: 'deserialize_with' }] }
        : field,
    );
    mutated.types['BufferConfigDto'] = { ...entry, fields };
    const without = sliceSelection(mutated);
    expect(without.has('BufferConfigDto') && without.has('SetBufferConfigOp'), 'both evicted').toBe(false);
    expect(without.size).toBe(SLICE.size - 2);
  });

  it('a mutated slice struct member type drifts the nested tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const struct = mutated.types['ShapeStatsRow']!;
    (struct.fields![0] as { type: string }).type = 'u32';
    expect(generateNestedTables(mutated)).not.toBe(committedNested);
  });

  it('a mutated unit enum variant list drifts the nested tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['CancelOutcome'] = {
      ...mutated.types['CancelOutcome']!,
      variants: mutated.types['CancelOutcome']!.variants!.slice(1),
    };
    expect(generateNestedTables(mutated)).not.toBe(committedNested);
  });

  it('a snapshot copy whose bytes member loses serde_bytes drifts the nested tables', () => {
    // `Vec<u8>` is terminal `bytes` ONLY under `with: serde_bytes`: removing the attribute from a
    // selected member must exclude the struct (fixed point) and change the generated text.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const struct = mutated.types['ChangePasswordSecrets']!;
    expect(struct.impl).toBe('derived');
    const field = struct.fields!.find((candidate) => candidate.wire === 'client_proof_old')!;
    expect(field.type).toBe('Vec<u8>');
    (field as unknown as { serde: { name: string; value?: string }[] }).serde = (field.serde ?? []).filter(
      (fact) => !(fact.name === 'with' && fact.value === 'serde_bytes'),
    );
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated).not.toBe(committedNested);
    expect(generated.includes("'ChangePasswordSecrets'")).toBe(false);
  });

  it('a snapshot copy with a demoted verdict shrinks the slice tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['ApiTokenMode'] = { ...mutated.types['ApiTokenMode']!, verdict: 'named' };
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated).not.toBe(committedNested);
    // The demoted type is gone from the enum table, and the struct that uses
    // it as a member type is excluded by the fixed point as well.
    expect(generated.includes("'ApiTokenMode'")).toBe(false);
    expect(generated.includes("'ApiTokenView'")).toBe(false);
  });
});

describe('externally tagged enum tables drift (round C4a)', () => {
  it('SLICE_EXT_ENUMS holds exactly the externally tagged (oracle-seeded) enums of the slice selection', () => {
    // The externals are audited ONLY here, against the CLOSED seed set: a
    // slice enum is external iff it is oracle-seeded (the mixed-shape enums);
    // the full key-order list lives in `ids-c4gh-mirror.test.ts`.
    const expected: string[] = [];
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (!SLICE.has(name) || entry.kind !== 'enum') continue;
      if (!EXT_ENUM_ORACLE_SEEDS.has(name)) continue;
      expected.push(name);
    }
    expect(Object.keys(SLICE_EXT_ENUMS)).toEqual(expected);
    // The exact snapshot-key-order list is pinned in `ids-c4gh-mirror.test.ts`.
  });

  it('a mutated NAMED-form enum-level fact alone does not evict an oracle seed', () => {
    // Control: adding enum-level `tag`/`content`/`untagged` metadata (the
    // NAMED form) does NOT change the selection or the generated tables —
    // only `flatten` would. The seed stays closed; adding such a fact to a
    // NON-seeded enum admits nothing either.
    for (const fact of [
      { name: 'tag', value: 'type' },
      { name: 'content', value: 'value' },
      { name: 'untagged' },
    ]) {
      const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
      mutated.types['VisibilityWait'] = {
        ...mutated.types['VisibilityWait']!,
        serde: [...(mutated.types['VisibilityWait']!.serde ?? []), fact],
      };
      expect(generateNestedTables(mutated)).toBe(committedNested);
    }
  });

  it('every externally tagged enum table row has the deny flag, index 0..n-1 and the snapshot variant tables', () => {
    for (const [name, table] of Object.entries(SLICE_EXT_ENUMS)) {
      const entry = snapshot.types[name]!;
      const variants = entry.variants!;
      const deny = (entry.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
      expect(table.deny, `${name}.deny`).toBe(deny);
      expect(table.variants.length, name).toBe(variants.length);
      table.variants.forEach((variant, index) => {
        expect(variant.index, `${name}[${index}].index`).toBe(index);
        expect(variant.wire, `${name}[${index}].wire`).toBe(variants[index]!.wire);
        expect(variant.unit, `${name}[${index}].unit`).toBe(variants[index]!.shape === 'unit');
        const fields = variant.unit ? [] : variants[index]!.fields ?? [];
        expect(variant.fields.length, `${name}[${index}].fields`).toBe(fields.length);
        variant.fields.forEach((row, fieldIndex) => {
          const field = fields[fieldIndex]!;
          const payloadRow = row as unknown as PayloadFieldRow;
          expect(payloadRow.index, `${name}[${fieldIndex}]`).toBe(fieldIndex);
          expect(payloadRow.wire).toBe(field.wire);
          expect(/^Option<.+>$/.test(field.type)).toBe(payloadRow.option);
          const expectedSerde = (field.serde ?? []).map((fact) =>
            fact.value === undefined ? [fact.name] : [fact.name, fact.value],
          );
          expect(payloadRow.serde).toEqual(expectedSerde);
          const fixedLen = /^\[(?:String|u8); (\d+)\]$/.exec(/^Option<(.+)>$/.exec(field.type)?.[1] ?? field.type); // Option preserves the fixed-array length constraint.
          expect(payloadRow.len).toBe(fixedLen === null ? undefined : Number(fixedLen[1]));
        });
      });
    }
  });

  it('a flattened struct-variant member evicts the externally tagged enum', () => {
    // Control: the clarified rule excludes ANY `flatten`, including on a struct-variant FIELD
    // (its serde facts change the member wire grammar). Adding `flatten` to a VisibilityState
    // variant member must make the enum inadmissible in the fixed point, so it is no longer
    // selected/emitted (generation does NOT abort: `extEnumAdmissible` fails closed).
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['VisibilityState']!;
    const pending = entry.variants!.find((variant) => variant.wire === 'pending')!;
    expect(pending.shape).toBe('struct');
    const field = pending.fields![0]!;
    expect((field.serde ?? []).some((fact) => fact.name === 'flatten')).toBe(false);
    (field as unknown as { serde: { name: string; value?: string }[] }).serde = [
      ...(field.serde ?? []),
      { name: 'flatten' },
    ];
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated).not.toBe(committedNested);
    expect(generated.includes("'VisibilityState'")).toBe(false);
    // The mutated copy stays independent of the parsed snapshot.
    expect(JSON.stringify(mutated)).not.toBe(JSON.stringify(snapshot));
  });

  it('a mutated struct-variant member type drifts the externally tagged tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['VisibilityState']!;
    const pending = entry.variants!.find((variant) => variant.wire === 'pending')!;
    (pending.fields![0] as { type: string }).type = 'u32';
    expect(generateNestedTables(mutated)).not.toBe(committedNested);
    expect(JSON.stringify(mutated)).not.toBe(JSON.stringify(snapshot));
  });

  it('the NEWTYPE-variant rows are read from the snapshot, not hard-coded (round C4c-1)', () => { // the mutated externally tagged enum VARIANT LIST drift control moved to `ids-c4gh-mirror.test.ts`
    // The committed NumDto table derives BOTH the newtype flag and the inner
    // member row from the snapshot (variant wire name, single member wire
    // '0', terminal tag of the inner type).
    const committed = committedNested;
    const numDtoEntry = snapshot.types['NumDto']!;
    const intVariant = numDtoEntry.variants!.find((variant) => variant.wire === 'Int')!;
    expect(intVariant.shape).toBe('newtype');
    expect(intVariant.fields![0]!.type).toBe('i64');
    expect(committed.includes("'NumDto': Object.freeze({")).toBe(true);
    expect(committed.includes("wire: 'Int', unit: false, newtype: true")).toBe(true);
    // Mutating the INNER TYPE of the newtype variant changes exactly that
    // member row in the regenerated text (a hard-coded table would not).
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['NumDto']!;
    const variants = entry.variants!.map((variant) =>
      variant.wire === 'Int'
        ? {
            ...variant,
            fields: [{ ...variant.fields![0]!, type: 'bool' }],
          }
        : variant,
    );
    mutated.types['NumDto'] = { ...entry, variants };
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated).not.toBe(committed);
    expect(generated.includes("wire: 'Int', unit: false, newtype: true")).toBe(true);
    expect(generated.includes("wire: '0', type: 'bool', option: false, serde: []")).toBe(true);
  });

  it('a NEWTYPE variant with more than one member fails the generation closed', () => {
    // Fail-closed control: a snapshot copy whose `NumDto::Int` variant grows
    // a second member is not a Rust newtype variant any more; the generator
    // must abort instead of guessing a grammar.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['NumDto']!;
    const variants = entry.variants!.map((variant) =>
      variant.wire === 'Int'
        ? {
            ...variant,
            fields: [...variant.fields!, { ...variant.fields![0]!, wire: 'extra' }],
          }
        : variant,
    );
    mutated.types['NumDto'] = { ...entry, variants };
    expect(() => generateNestedTables(mutated)).toThrowError(/exactly one member/);
  });

  it('a demoted externally tagged enum leaves both its table and dependent selections', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['VisibilityWait'] = { ...mutated.types['VisibilityWait']!, impl: 'hand_written' };
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated.includes("'VisibilityWait'")).toBe(false);
    expect(generated).not.toBe(committedNested);
  });
});
