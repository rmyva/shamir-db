/**
 * The independent fixed-point mirror of `sliceSelection` (round C4c-2 shape)
 * and the closed adapter/module-name seed mirrors it reads, shared by
 * `nested-adapters.test.ts`. Every list here is independently pinned — a
 * mirror that disagrees with `../generate-nested.ts` is how a previous round
 * broke CI — and the snapshot load happens once, here.
 */
import { readFileSync } from 'node:fs';
import { OPTIONAL_BIN_MEMBER_SEEDS } from '../nested-seeds.js';
import { clientSnapshot } from '../pinned-member-facts.js';

/** The part of the snapshot the mirror reads. */
export interface SnapshotType {
  readonly kind?: string;
  readonly verdict?: string;
  readonly impl?: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  readonly variants?: readonly {
    readonly wire: string;
    // Optional: only the sparse family carries explicit ids.
    readonly id?: number;
    readonly shape: string;
    readonly fields?: readonly { readonly wire: string; readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[];
  }[];
  readonly fields?: readonly { readonly wire: string; readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[];
}

/** Exact owner/field-wire + member type + single `with` fact matcher (mirror of `fieldRidesOptionalBin` in `../generate-nested.ts`); an unseeded owner key fails closed. */
function fieldRidesOptionalBin(field: { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }, owner?: string): boolean {
  if (owner === undefined) return false;
  const seed = OPTIONAL_BIN_MEMBER_SEEDS[owner];
  const facts = (field.serde ?? []).filter((fact) => fact.name === 'with');
  return seed !== undefined && field.type === seed.type && facts.length === 1 && facts[0]!.value === seed.fact;
}

export interface Snapshot {
  readonly types: Record<string, SnapshotType>;
}

// Same path as `ids-drift.test.ts`, which lives in this directory.
const snapshotUrl = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);

export const snapshot = clientSnapshot(JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot);

/** The closed, independently pinned adapter and module-name mirror. */
export const ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = {
  DurabilityOverride: 'durability-override',
  TableRef: 'table-ref',
  TransactionInfo: 'transaction-info',
  // Round C4c-2 continuation: the `record_id_wire` fixed 16-byte bin form.
  RecordId: 'record-id',
  // Round C4e: the Filter component adapters (mirror of `ADAPTER_MODULE_NAMES`
  // in `../nested-seeds.ts`).
  Filter: 'filter',
  FilterValue: 'filter-value',
  // Round C4d: the three hand-written admin request adapters
  // (`adapters/impl/c4d/requests.ts`), pinned by the converted oracles under
  // `converted/admin_side/requests/`.
  ListActivityReq: 'list-activity-req',
  ListShapeStatsReq: 'list-shape-stats-req',
  ResetShapeStatsReq: 'reset-shape-stats-req',
  // Round C4hi: the raw-bin `ByteBuf` adapter (mirror of `ADAPTER_MODULE_NAMES`).
  ByteBuf: 'byte-buf',
  // Round C4j: the two data-terminal adapters (mirror of
  // `ADAPTER_MODULE_NAMES` in `../nested-seeds.ts`; the oracles are cited
  // there — inserted_record_tests.rs 22-59, value.rs 60-95).
  InsertedRecord: 'inserted-record',
  QueryValue: 'query-value',
  // Round C4k: adapters selected from its independent seed module.
  FieldRuleDto: 'field-rule-dto',
  QueryRecord: 'query-record',
  ReplRequest: 'root-enum',
  ReplResponse: 'root-enum',
  BatchResponse: 'batch-response',
  SchemaMigrationSubmission: 'schema-migration-submission',
  SchemaMigrationMetadata: 'schema-migration-metadata',
  SchemaMigrationFunctionDependencies: 'schema-migration-function-dependencies',
  SchemaMigrationOp: 'schema-migration-op',
  SchemaMigrationAdminOp: 'schema-migration-admin-op',
  // Round C4m: the batch request graph adapters (mirror of
  // `C4M_ADAPTER_MODULE_NAMES` in `../../c4l-seeds.ts`; the oracles are
  // cited there — execute_oracle_tests.rs FRAME A/B/C, request_tests.rs
  // 620-748, write_ops/{deliver_mode,for_each_op,subscribe_op}_tests.rs).
  BatchRequest: 'batch-request',
  QueryEntry: 'query-entry',
  SubBatchOp: 'sub-batch-op',
  ForEachOp: 'for-each-op',
  BatchOp: 'batch-op',
  DeliverMode: 'deliver-mode',
  SubscribeOp: 'subscribe-op',
  SubscriptionSource: 'subscription-source',
  // Round numeric-fktsgen (task #2331): the hand-written custom numeric codecs.
  DVal: 'dval',
  WireFault: 'wire-fault',
};
export const ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set(Object.keys(ADAPTER_MODULE_NAMES));
export const C4L_ROOT_ENUM_ADAPTER_MIRROR: Readonly<Record<string, string>> = {
  ReplRequest: 'root-enum',
  ReplResponse: 'root-enum',
};
export const C4L_ADAPTER_MODULES: Readonly<Record<string, string>> = {
  BatchResponse: 'batch-response',
  SchemaMigrationSubmission: 'schema-migration-submission',
  SchemaMigrationMetadata: 'schema-migration-metadata',
  SchemaMigrationFunctionDependencies: 'schema-migration-function-dependencies',
  SchemaMigrationOp: 'schema-migration-op',
  SchemaMigrationAdminOp: 'schema-migration-admin-op',
};
// Round C4m mirror (of `C4M_ADAPTER_IMPL` in `../../c4l-seeds.ts`): the
// snapshot `impl` each C4m seed must carry (BatchOp/QueryEntry are
// hand_written; the derived four are `derived`).
export const C4M_ADAPTER_IMPL_MIRROR: Readonly<Record<string, string>> = {
  BatchRequest: 'hand_written',
  QueryEntry: 'hand_written',
  SubBatchOp: 'hand_written',
  ForEachOp: 'derived',
  BatchOp: 'hand_written',
  DeliverMode: 'derived',
  SubscribeOp: 'derived',
  SubscriptionSource: 'custom numeric codec',
};
export const C4M_ADAPTER_MODULES_MIRROR: Readonly<Record<string, string>> = {
  BatchRequest: 'batch-request',
  QueryEntry: 'query-entry',
  SubBatchOp: 'sub-batch-op',
  ForEachOp: 'for-each-op',
  BatchOp: 'batch-op',
  DeliverMode: 'deliver-mode',
  SubscribeOp: 'subscribe-op',
  SubscriptionSource: 'subscription-source',
};
export const ADAPTER_ORACLE_SEEDS_C4L: ReadonlySet<string> = new Set(Object.keys(C4L_ADAPTER_MODULES));
export const ADAPTER_ORACLE_SEEDS_C4M: ReadonlySet<string> = new Set(Object.keys(C4M_ADAPTER_MODULES_MIRROR));
// Round C4f item 4: the FIRST adapter-membership parent seed (mirror of
// `ADAPTER_MEMBER_STRUCT_SEEDS` in `../nested-seeds.ts`; the pinning
// composition and the root-oracle sample are cited there). Round C4hi adds
// the six adapter-riding plain structs (same mirror rule).
export const ADAPTER_MEMBER_STRUCT_SEEDS: ReadonlySet<string> = new Set([
  'StatusRepository',
  // Round C4j: the operand-bearing write ops (mirror of
  // `ADAPTER_MEMBER_STRUCT_SEEDS` in `../nested-seeds.ts`; set_op_tests.rs
  // 17-19, update_op_tests.rs 15-82, execute_oracle_tests.rs 330-333).
  'SetOp', 'UpdateOp', 'InsertOp',
  'DeleteOp', 'CallOp', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp', // SubscriptionSource: C4m adapter family
  // Round C4j2: the two structs riding the adapter-owned `QueryValue`/`FilterValue`
  // members (constraints_dto_wire_tests.rs 92-347, create_index_op_tests.rs 92-302).
  'ConstraintsDto', 'CreateIndexOp',
  // Round C4k remainder mirrors: the five read/DDL structs riding adapter-owned
  // members — `ReadQuery` (TableRef; read_query_tests.rs 21-432), `QueryResult`
  // (TransactionInfo/QueryRecord/QueryValue; query_result_tests.rs 44-279) and
  // `AddSchemaRuleOp`/`CreateTableOp`/`SetTableSchemaOp` (FieldRuleDto;
  // ddl_ops_side/*_op_tests.rs exact literals).
  'ReadQuery', 'QueryResult', 'AddSchemaRuleOp', 'CreateTableOp', 'SetTableSchemaOp',
  // Round numeric-fktsgen: ReactiveError rides the adapter-owned WireFault member.
  'ReactiveError',
]);
// Round numeric-fktsgen mirror of the closed hand-written seed lists.
const HANDWRITTEN_EXT_ENUM_SEEDS: ReadonlySet<string> = new Set(['SelectItem', 'SelectExpr', 'AggregateField', 'SelectExprValue']);
const PLAIN_HANDWRITTEN_STRUCT_SEEDS: ReadonlySet<string> = new Set(['UpdateSelect', 'DeleteSelect', 'InsertSelect', 'ReadQuery', 'Select', 'GroupBy', 'OrderBy', 'OrderByItem', 'ForeignKeyDto', 'CompareDto', 'UpdateOp', 'SetOp', 'DeleteOp']);
const PINNED_WITH_FACTS: Readonly<Record<string, string>> = { pagination_key: 'Vec<DVal>', scope_table_wire: 'Vec<ScopeTable>' };
function fieldRidesPinnedWith(field: { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }): boolean {
  const facts = (field.serde ?? []).filter((fact) => fact.name === 'with');
  return facts.length === 1 && PINNED_WITH_FACTS[facts[0]!.value ?? ''] === field.type;
}
// Round C4hi MEMBER-LEVEL pair gate (independent mirror of
// `VEC_FIELD_PATH_MEMBER_SEEDS` in `../nested-seeds.ts`): exact
// `${typeName}.${field.wire}` pairs whose membership rides the exact
// `Vec<FieldPath>` widening, on TOP of `STRUCT_ORACLE_SEEDS` and the
// adapter-member gate (`group_by_tests.rs` 17, 21, 26-29, 94-96).
export const VEC_FIELD_PATH_MEMBER_SEEDS: ReadonlySet<string> = new Set(['GroupBy.fields']);
// Round C4j2 MEMBER-LEVEL pair-gate mirror: exact `${typeName}.${field.wire}` pairs
// whose membership rides the exact `Vec<Vec<String>>` widening
// (create_index_op_tests.rs MINIMAL_NUMERIC 92-103, FULL_NUMERIC 139-162).
export const VEC_VEC_STRING_MEMBER_SEEDS: ReadonlySet<string> = new Set(['CreateIndexOp.fields', 'CreateIndexOp.include']);
// Round C4j2 mirrors: the decode-only `deserialize_with` validators whose numeric bytes
// are pinned (`select_item_tests.rs` 7-12/594-617; `create_index_op_tests.rs` 204-282)
// and the path-qualified `is_false` skip alias (constraints_dto_wire_tests.rs 61-64).
export const PINNED_DESERIALIZE_WITH: Readonly<Record<string, string>> = {
  deserialize_aggregate_input: 'Option<FilterValue>', deserialize_fts_tokenizer: 'Option<String>',
  deserialize_vector_metric: 'Option<String>', deserialize_vector_quantization: 'Option<String>',
  nil_preserving_query_result_value: 'Option<QueryResultValue>',
};
// Round batch-l O8 mirror (of `PINNED_WRITE_SLOT_OPERAND_HELPERS` in
// `../pinned-member-facts.ts`): the CLOSED write-slot operand helper pairs
// (`types.rs` 102-103/146-147/186-194; operand.rs 23 + the literal
// fall-through: literal bytes = the plain member form), keyed exact
// `Type.member`, value = `[raw type, serialize fn, deserialize fn]`.
export const PINNED_WRITE_SLOT_OPERAND_HELPERS: Readonly<Record<string, readonly [string, string, string]>> = {
  'InsertOp.values': ['Vec<QueryValue>', 'serialize_values', 'deserialize_values'],
  // Round numeric-fktsgen mirror: the DVal write-slot members and the two hook pairs.
  'UpdateOp.set': ['crate::write::DVal', 'serialize_write_dval', 'deserialize_write_dval'],
  'SetOp.key': ['crate::write::DVal', 'serialize_write_dval', 'deserialize_write_dval'],
  'SetOp.value': ['crate::write::DVal', 'serialize_write_dval', 'deserialize_write_dval'],
  'CreateIndexOp.functional_args': ['Option<Vec<QueryValue>>', 'crate::ops::write::operand::serialize_literal_dvals', 'deserialize_nonnull_literal_dvals'],
  'ConstraintsDto.one_of': ['Option<Vec<DVal>>', 'crate::ops::write::operand::serialize_literal_dvals', 'crate::ops::write::operand::deserialize_literal_dvals'],
  'InsertConflict.target': ['Vec<IdPath>', 'serialize_targets', 'deserialize_targets'],
};
export const QUALIFIED_SKIP_VALUES: ReadonlySet<string> = new Set([
  'crate::admin::types::schema_ops::is_false',
  // Round C4k remainder mirror: the three read-chain predicates pinned by the
  // ReadQuery/QueryResult goldens (read_query_tests.rs 21-432,
  // query_result.rs 131-207).
  'Pagination::is_none', 'Temporal::is_latest', 'std::ops::Not::not',
]);

/** Round C4d/C4l INDEPENDENT root-qualified enum-payload seed mirror (must mirror
 * `ROOT_ENUM_PAYLOAD_SEEDS` in `../nested-seeds.ts`): keys are `<root>:<wire>`
 * because the same-named `repl` variant exists on BOTH roots; round C4l admits
 * both the `DbRequest` and the `DbResponse` one into the `<ROOT>_PAYLOAD_ENUMS` tables. */
export const ROOT_ENUM_PAYLOAD_SEEDS_MIRROR: ReadonlySet<string> = new Set(['DbRequest:repl', 'DbResponse:repl']);

// Round 373 (`InsertOp.on_conflict` wire closure) INDEPENDENT inventory
// mirror of `C4L_SNAPSHOT_ADDITIONS` in `../../c4k-seeds.ts`: the closed
// round additions, pinned from THIS file's own snapshot load. Both join the
// nested slice through the generator's plain rules with NO widened fact —
// `ConflictAction` is an all-unit plain derived enum (`SLICE_ENUMS`, bare
// declaration index, `indexed_keys.rs` `serialize_unit_variant`) and
// `InsertConflict` is a derived plain struct over the `string-array`
// terminal and that enum (oracle `converted/roots_side/insert_conflict_tests.rs`
// pins the REAL-encoder bytes) — so no selection gate widens; the fixed-point
// `sliceSelection` above already reproduces both committed rows.
export const C4L_SNAPSHOT_ADDITIONS_MIRROR: ReadonlySet<string> = new Set([
  'InsertConflict',
  'ConflictAction',
]);

// Round C4l: the nested slice additions of the replication roots and the
// publication DDL (mirror of `C4L_SLICE_ADDITIONS` in `../../c4l-seeds.ts`).
export const C4L_SLICE_ADDITIONS_MIRROR: ReadonlySet<string> = new Set(['ReplResponse', 'ReplRepoInfo', 'CreatePublicationOp', 'ReplScope']);


/**
 * Mirror of the generator's `payloadEnumType` inner-type gate (round C4d):
 * the seeded NEWTYPE variant `<root>:${wire}` is an enum payload ONLY when
 * its inner type is a slice EXTERNALLY TAGGED enum (no enum-level
 * `flatten`) with at least one non-unit variant — an already-selected
 * ALL-UNIT enum is never admitted; the key stays the exact root-qualified
 * `${root}:${wire}` (mirror of `ROOT_ENUM_PAYLOAD_SEEDS` in
 * `../nested-seeds.ts`).
 */
export function payloadEnumInnerAdmissible(
  root: string,
  wire: string,
  inner: string,
  slice: ReadonlySet<string>,
): boolean {
  if (!ROOT_ENUM_PAYLOAD_SEEDS_MIRROR.has(`${root}:${wire}`)) return false;
  if (!EXT_ENUM_ORACLE_SEEDS.has(inner) || !slice.has(inner)) return false;
  const entry = snapshot.types[inner];
  if (entry === undefined || entry.kind !== 'enum') return false;
  if ((entry.serde ?? []).some((fact) => fact.name === 'flatten')) return false;
  return (entry.variants ?? []).some((variant) => variant.shape !== 'unit');
}

/** Strip one `Option`/`Vec` wrapper. */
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

/** Rust-level terminal membership (C2/C4c-1 parity mirror). */
function baseIsTerminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    base === 'usize' ||
    base === 'f64' ||
    /^\[String; \d+\]$/.test(base) ||
    /^\[u8; \d+\]$/.test(base) || // round C4d: the fixed byte-array terminal
    /^[ui](8|16|32|64)$/.test(base)
  );
}

function newtypeTerminal(type: string): boolean {
  // Round C4d review fix: a `[u8; N]` inner type is NOT a newtype terminal —
  // the generator's `terminalTag` has no byte-array tag (byte arrays are a
  // MEMBER grammar only, `memberTag`), so the mirror excludes it here too.
  return type !== 'Vec<u8>' && !/^\[String; \d+\]$/.test(type) && !/^\[u8; \d+\]$/.test(type) && baseIsTerminal(type);
}

/** Independent fixed-point mirror of `sliceSelection` (C4c-2 shape); member eligibility mirrors `memberTag`. */
export function sliceSelection(
  input: Snapshot = snapshot,
  adapterStructSeeds: ReadonlySet<string> = ADAPTER_MEMBER_STRUCT_SEEDS,
): ReadonlySet<string> {
  const slice = new Set<string>(['SecretString']);
  let changed = true;
  while (changed) {
    changed = false;
    for (const name of Object.keys(input.types)) {
      const entry = input.types[name]!;
      if (slice.has(name)) continue;
      if (name === 'ReplRequest' || name === 'ReplResponse') {
        // Round C4l: both replication ROOT enums ride the dedicated verdict
        // bypass (mirrors `../generate-nested.ts`): their ext-enum bytes are
        // pinned by `repl_request_tests.rs` / `repl_response_tests.rs`.
        if (extEnumAdmissible(name, entry, slice)) { slice.add(name); changed = true; }
        continue;
      }
      if (ADAPTER_ORACLE_SEEDS_C4L.has(name)) continue;
      // Round C4m mirror (of `../generate-nested.ts`): the batch request
      // graph adapter seeds stay out of the slice exactly like the C4l ones.
      if (ADAPTER_ORACLE_SEEDS_C4M.has(name)) continue;
      const extCandidate = entry.kind === 'enum' &&
        (entry.impl === 'derived' || HANDWRITTEN_EXT_ENUM_SEEDS.has(name)) && EXT_ENUM_ORACLE_SEEDS.has(name);
      if (entry.verdict !== 'indexed' && !extCandidate) continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        // Round C4f audit fix: the all-unit branch is gated by the generic
        // closed `EXT_ENUM_BOX_MEMBER_SEEDS` completeness FIRST (mirror of
        // `generate-nested.ts`) — a seeded ext enum whose pinned arithmetic
        // variants are missing, duplicated or mutated to unit shapes can
        // never become an all-unit `SLICE_ENUMS` entry.
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit') &&
            boxEnumSeedsComplete(name, variants)) {
          slice.add(name);
          changed = true;
        } else if (extCandidate && extEnumAdmissible(name, entry, slice)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'newtype') {
        const fields = entry.fields ?? [];
        if (!(entry.serde ?? []).some((fact) => fact.name === 'transparent')) continue;
        if (fields.length === 1 && newtypeTerminal(fields[0]!.type)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'struct') {
        // Round fkts5 mirror (of `../generate-nested.ts`): the STRICT NUMERIC
        // oracle seeds are NOT derived — `InsertOp` is `hand_written`
        // (`strict_numeric_keys`, tombstone member 1) and a `custom numeric
        // codec` struct with fixed `numeric_id` members may join through its
        // own STRUCT_ORACLE_SEEDS entry. Everything else non-derived fails
        // closed exactly as before.
        const handWrittenPlain = entry.impl === 'hand_written' && PLAIN_HANDWRITTEN_STRUCT_SEEDS.has(name) &&
          !(entry.serde ?? []).some((fact) => fact.name === 'strict_numeric_keys') && !HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS.has(name);
        if (entry.impl !== 'derived' && !handWrittenPlain) {
          const fields = entry.fields ?? [];
          const seedOk =
            (STRUCT_ORACLE_SEEDS.has(name) || NUMERIC_CODEC_STRUCT_ORACLE_SEEDS.has(name) || HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS.has(name)) && fields.length > 0 &&
            fields.every((field) =>
              (field.serde ?? []).some((fact) => fact.name === 'tombstone') ||
              fieldRidesBin16(field, `${name}.${field.wire}`) ||
              structMemberAdmissible(field, slice, `${name}.${field.wire}`));
          const strictNumeric = entry.impl === 'hand_written' && seedOk &&
            (entry.serde ?? []).some((fact) => fact.name === 'strict_numeric_keys');
          const denyUnknownNumeric = entry.impl === 'hand_written' && seedOk && HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS.has(name) &&
            (entry.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields'); // round numeric-fkts20: the deny_unknown_fields (no strict_numeric_keys) hand_written ops ride HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS instead (mirror of `../generate-nested.ts`)
          const customNumeric = entry.impl === 'custom numeric codec' && seedOk &&
            fields.every((field) => typeof (field as { readonly numeric_id?: number }).numeric_id === 'number');
          if (strictNumeric || customNumeric || denyUnknownNumeric) {
            slice.add(name);
            changed = true;
          }
          continue;
        }
        const fields = entry.fields ?? [];
        if (fields.length === 0) continue;
        const pinnedBytes = fields.every((field) => {
          const facts = field.serde ?? [];
          return (
            facts.every(
              (fact) =>
                // Round grammar: each `deserialize_with` fact is checked on
                // its OWN value — no unpinned extra deserializer rides a
                // pinned double-option fact. Round C4j2: the closed
                // decode-only validators are pinned byte rules on their
                // exact member types. Round batch-l O8: the closed
                // write-slot operand helper pairs on their exact
                // `Type.member` keys.
                (fact.name !== 'deserialize_with' ||
                  fact.value === 'deserialize_tx_isolation' ||
                  (fact.value === 'deserialize_double_option' && field.type === 'Option<Option<u64>>') ||
                  PINNED_DESERIALIZE_WITH[fact.value ?? ''] === field.type ||
                  (PINNED_WRITE_SLOT_OPERAND_HELPERS[`${name}.${field.wire}`] !== undefined &&
                    PINNED_WRITE_SLOT_OPERAND_HELPERS[`${name}.${field.wire}`]![0] === field.type &&
                    PINNED_WRITE_SLOT_OPERAND_HELPERS[`${name}.${field.wire}`]![2] === fact.value)) &&
                (fact.name !== 'with' || (fact.value === 'serde_bytes' && field.type === 'Vec<u8>') || fieldRidesOptionalBin(field, `${name}.${field.wire}`) || fieldRidesPinnedWith(field) ||
                  // Round C4f: the closed base58 `RecordId` member forms are
                  // pinned byte rules (scalars/record_id_string.rs and the
                  // cited converted oracles). Audit hardening: the WHOLE
                  // field must be an exact single-fact rider — a duplicated
                  // or extra `with` fact fails even behind a valid first one.
                  fieldRidesBase58(field)),
            ) &&
            (field.type !== 'Vec<u8>' || facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes'))
          );
        });
        const allIn =
          pinnedBytes &&
          fields.every((field) => structMemberAdmissible(field, slice, `${name}.${field.wire}`)) &&
          // Admissible without adapters keeps the C4c-1 gate; an adapter-riding struct needs its seed.
          (!structNeedsC4C1Seed(fields, slice) || STRUCT_ORACLE_SEEDS.has(name)) &&
          (!structRidesAdapterMembership(fields) || adapterStructSeeds.has(name)) &&
          // Round C4f base58 gate (audit fix, edge case 2, mirror of
          // `base58FieldSeedsMatch` in `../generate-nested.ts`): a parent
          // seeded in `BASE58_MEMBER_STRUCT_SEEDS` ALWAYS invokes its exact
          // map check — zero recognized base58 riders (seeded member deleted
          // or type replaced with plain `String`) fails closed too.
          (BASE58_MEMBER_STRUCT_SEEDS.has(name)
            ? base58FieldSeedsMatch(name, fields)
            : !fields.some(fieldRidesBase58)) &&
          // Round grammar: the two new member forms are seeded closures.
          (!structRidesDoubleOption(fields) || DOUBLE_OPTION_STRUCT_SEEDS.has(name)) &&
          (!structRidesTuplePair(fields) || TUPLE_PAIR_STRUCT_SEEDS.has(name)) &&
          // Round replication: the exact `optional_bin` member closure is seeded
          // (mirror of `../generate-nested.ts`); unseeded riders fail closed.
          (!fields.some((field) => fieldRidesOptionalBin(field, `${name}.${field.wire}`)) || STRUCT_ORACLE_SEEDS.has(name)) &&
          // Round C4hi MEMBER-LEVEL pair gate (mirror of `../generate-nested.ts`):
          // every exact `Vec<FieldPath>` member must be pair-seeded.
          fields.every(
            (field) =>
              field.type !== 'Vec<FieldPath>' ||
              VEC_FIELD_PATH_MEMBER_SEEDS.has(`${name}.${field.wire}`),
          ) &&
          // Round C4j2 MEMBER-LEVEL pair gate (mirror of `../generate-nested.ts`):
          // every exact `Vec<Vec<String>>` member must be pair-seeded.
          fields.every(
            (field) =>
              field.type !== 'Vec<Vec<String>>' ||
              VEC_VEC_STRING_MEMBER_SEEDS.has(`${name}.${field.wire}`),
          );
        if (allIn) {
          slice.add(name);
          changed = true;
        }
      }
    }
  }
  return slice;
}

/** The C4c-1 widened-fact mirror of `structNeedsOracleSeed` (round grammar:
 * the two new member forms and the `BufferConfigPatch` addition are widened
 * facts too). */
function structNeedsC4C1Seed(fields: readonly { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[], slice: ReadonlySet<string>): boolean {
  return fields.some((field) => {
    const base = shortName(unwrapBase(field.type));
    if (base === 'usize' || base === 'f64' || /^\[String; \d+\]$/.test(base) || /^\[u8; \d+\]$/.test(base)) return true;
    // Round C4gh: the `FieldPath` alias admission is a widened fact too.
    if (base === 'FieldPath') return true;
    // Round C4j2: the exact `Vec<Vec<String>>` member form is a widened fact too; round numeric-fkts20: the exact `Vec<IdPath>` form.
    if (field.type === 'Vec<Vec<String>>' || field.type === 'Vec<IdPath>') return true;
    if (structRidesDoubleOption([field]) || structRidesTuplePair([field])) return true; // round grammar
    if (C4C1_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    if (C4GH_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    // Round C4f item 4: the adapter-membership slice addition is a widened
    // fact of its own round (mirror of `generate-nested.ts`).
    if (C4F_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    // Round C4j2: the round's OWN additions are widened facts too (mirror of
    // `C4J2_SLICE_ADDITIONS` below / `../pinned-member-facts.ts`).
    if (C4J2_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    return GRAMMAR_SLICE_ADDITIONS.has(base) && slice.has(base);
  });
}

/**
 * Round C4j2 closure-gate mirror (of `C4J2_SLICE_ADDITIONS` in
 * `../pinned-member-facts.ts`): `Select` closes over the seeded `SelectItem`
 * ext enum and `ReadQuery` over `Pagination`; neither carries a converted
 * exact-byte struct oracle, so both fail closed and stay OUT of the
 * generated tables (the +308/42064 drift of task #2140). Round C4k then
 * ADMITTED `Select` once the owner budget decision moved the derived
 * `SLICE_DEPTH_BUDGET` from 4 to 5 (seeded in `STRUCT_ORACLE_SEEDS`
 * below); the C4k remainder ADMITTED `ReadQuery` too (oracle f1ec38025,
 * `read_query_tests.rs` 21-432, seeded in `STRUCT_ORACLE_SEEDS`).
 */
const C4J2_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['Pagination', 'SelectItem']);

/** Round grammar gates (mirror of `generate-nested.ts`): the seeded double-option and tuple-pair member forms. */
function structRidesDoubleOption(fields: readonly { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[]): boolean {
  return fields.some(
    (field) =>
      field.type === 'Option<Option<u64>>' &&
      (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option'),
  );
}

function structRidesTuplePair(fields: readonly { readonly type: string }[]): boolean {
  return fields.some((field) => field.type === 'Vec<(u64, String)>');
}

/** The C4c-2 widened-fact mirror of `structRidesAdapterMembership`. Round
 * C4f: a member riding the closed base58 form resolves through the new
 * member tag, not the registry — it is not an adapter-membership ride. */
function structRidesAdapterMembership(fields: readonly { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[]): boolean {
  return fields.some((field) => ADAPTER_ORACLE_SEEDS.has(shortName(unwrapBase(field.type))) && !fieldRidesBase58(field));
}

/** Mirror of the generator's `structMemberAdmissible` (memberTag parity). */
export function structMemberAdmissible(
  field: { readonly type: string; readonly wire?: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }, slice: ReadonlySet<string>, owner?: string,
): boolean {
  const inner = /^Option<(.+)>$/.exec(field.type)?.[1] ?? field.type;
  const vecMatch = /^Vec<(.+)>$/.exec(inner);
  // Round grammar: the pinned tuple-pair member is a terminal-per-element form;
  // the double-option member only with its exact pinned fact (memberTag parity).
  if (field.type === 'Vec<(u64, String)>') return true;
  // Round C4k remainder: the exact `Option<Vec<u64>>` member form (the
  // `QueryResult.versions` member; query_result_tests.rs FULL goldens).
  if (field.type === 'Option<Vec<u64>>') return true;
  if (field.type === 'Option<Vec<u8>>') {
    const seed = owner === undefined ? undefined : OPTIONAL_BIN_MEMBER_SEEDS[owner];
    const facts = (field.serde ?? []).filter((fact) => fact.name === 'with');
    return seed !== undefined && seed.type === field.type && facts.length === 1 && facts[0]!.value === seed.fact;
  }
  if (
    field.type === 'Option<Option<u64>>' &&
    (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')
  ) {
    return true;
  }
  const base = shortName(vecMatch === null ? unwrapBase(field.type) : vecMatch[1]!);
  if (vecMatch === null) {
    // Round C4gh: the closed `FieldPath`/`IdPath` aliases are plain members.
    return baseIsTerminal(base) || base === 'FieldPath' || base === 'IdPath' || slice.has(base) || ADAPTER_ORACLE_SEEDS.has(base) || base === 'QueryResultValue';
  }
  if (base === 'u8') {
    return field.type === 'Vec<u8>' && (field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes');
  }
  // Round C4hi: the exact `Vec<FieldPath>` alias-element form (the seeded
  // `GroupBy` widening; memberTag parity); round C4j2: `Vec<Vec<String>>` too;
  // round numeric-fkts20: `Vec<IdPath>` (the retyped CreateIndexOp members).
  if (field.type === 'Vec<FieldPath>' || field.type === 'Vec<Vec<String>>' || field.type === 'Vec<IdPath>') return true;
  return base === 'String' || slice.has(base) || ADAPTER_ORACLE_SEEDS.has(base) || base === 'QueryResultValue';
}

/** The closed C4a/C4c-1 externals mirror of `EXT_ENUM_ORACLE_SEEDS`. */
const EXT_ENUM_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'VisibilityWait',
  'VisibilityState',
  'ListOp',
  'GroupRef',
  'ActivityRow',
  'ResourceRef',
  'SelectExprValue',
  'AggregateField',
  'NumDto',
  // Round C4gh (mirror of `EXT_ENUM_ORACLE_SEEDS` in `../nested-seeds.ts`).
  'At',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
  // Round C4d mirror: `admin_side/repl_request_tests.rs` pins the bytes.
  'ReplRequest',
  // Round C4f item 3 mirror: `read_side/tagged/select_expr_tests.rs` pins
  // every accept and reject frame; the recursive `Box<SelectExpr>` member
  // rides the exact-type rule in `memberAdmissible` below (the generated
  // graph's `SLICE_DEPTH_BUDGET` bounds the recursion).
  'SelectExpr',
  // Round C4j2 mirrors: `pagination_tests.rs` 65-380 and
  // `select_item_tests.rs` 109-617 pin every accept and reject frame.
  'Pagination',
  'SelectItem',
  // Round C4k remainder mirror: the ReadQuery goldens (`read_query_tests.rs`
  // 21-432) pin the `Temporal` frames (FULL_NUMERIC bytes
  // `07 81 01 81 00 81 00 09` = `AsOf{at: Version(9)}`, FULL_NAMED
  // `"temporal":{"kind":"as_of","at":{"version":9}}`).
  'Temporal',
  // Round C4l mirror: the ReplResponse goldens (`repl_response_tests.rs` —
  // Hello with nonempty publications, Pull and Error) pin the frames;
  // admitted through the dedicated verdict bypass in `sliceSelection`.
  'ReplResponse',
  // Replicated Pull DTO mirror: `Actor`'s numeric enum IDs are pinned by the
  // System/Admin(42)/User(73) event frames (`event_tests.rs`,
  // `vectors/numeric_vectors.json`).
  'Actor',
  'MetricValue', // #2831: the vector `dbresponse-server-metrics` pins both newtype variants.
]);

const C4C1_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'ActivityRow', 'ResourceRef', 'SelectExprValue', 'AggregateField',
  'NumDto', 'BatchLimits', 'BufferConfigDto', 'SetBufferConfigOp',
]);

/** Round C4gh closure-gate additions mirror (`C4GH_SLICE_ADDITIONS` in `../nested-seeds.ts`). */
const C4GH_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'At', 'OrderByItem', 'DdlOpKind', 'DdlOpState', 'PurgeScope', 'SubAction',
  'OrderBy', 'ChgrpOp', 'ChmodOp', 'ChownOp', 'PurgeHistoryOp', 'AlterSubscriptionOp',
]);

// Mirror of `../pinned-member-facts.ts` `NUMERIC_CODEC_STRUCT_ORACLE_SEEDS` /
// `BIN16_MEMBER_SEEDS` / `fieldRidesBin16`: the two hand-written interner op
// structs (batch_op_tests.rs 831-851) whose `Inc` members are fixed BIN16.
const NUMERIC_CODEC_STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set(['InternerDumpOp', 'InternerTouchOp']); const HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set(['CreateIndexOp']); // round numeric-fkts20: the ONE deny_unknown_fields hand_written admission seed (mirror of `HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS` in `../pinned-member-facts.ts`; the Vec<IdPath> CreateIndexOp fields/include members, create_index_op_tests.rs MINIMAL_NUMERIC 30-45 / FULL_NUMERIC 49-83)
const BIN16_MEMBER_SEEDS: Readonly<Record<string, string>> = {
  'InternerTouchOp.incarnation': '[u8; 16]',
  'InternerDumpOp.incarnation': 'Option<[u8; 16]>',
};
function fieldRidesBin16(field: { readonly type: string }, memberKey: string): boolean {
  return BIN16_MEMBER_SEEDS[memberKey] === field.type;
}

const STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  // Replicated Pull DTOs: numeric event vectors in the shared Rust oracle
  // (`wire/replicated/event_tests.rs`, `vectors/numeric_vectors.json`).
  'ReplicatedEvent', 'ReplicatedRecordChange',
  'BufferConfigDto', 'SetBufferConfigOp', 'BatchLimits', 'OrderBy', 'OrderByItem',
  'ChgrpOp', 'ChmodOp', 'ChownOp', 'PurgeHistoryOp', 'AlterSubscriptionOp',
  // Round grammar (mirror of `../nested-seeds.ts`; buffer_config_tests.rs
  // 184-201, buffer_ops_tests.rs 48-62, interner_delta_tests.rs 9-74).
  'BufferConfigPatch', 'AlterBufferConfigOp', 'InternerDelta',
  'SchemaMigrationPredecessor', // round C4d: the [u8; 32] widening rider
  // Round C4f: `DdlOpStatus` rides the C4GH_SLICE_ADDITIONS closure over
  // `DdlOpKind`/`DdlOpState` (record_id_string_tests.rs lines 76-104 pin
  // its member set and values).
  'DdlOpStatus',
  // Round C4f item 2: `ActivityPage` rides the C4C1 addition `ActivityRow`
  // (activity_row_tests.rs lines 103-110 / 136-141 pin the row bytes; the
  // root-oracle sample response_tests.rs lines 236-241 pins the page at
  // variant id 11 against the REAL encoder — see `../nested-seeds.ts`).
  'ActivityPage',
  // Round C4f item 4: `OperatorStatus` rides the C4F addition
  // `StatusRepository` (response_tests.rs lines 72-107 / 353-358 pin the
  // root `status` sample at variant id 26 against the REAL encoder — see
  // `../nested-seeds.ts`).
  'OperatorStatus',
  // Round C4hi: the six adapter-riding plain structs (mirror of
  // `../nested-seeds.ts`; delete_op_tests.rs 21-24/106-244,
  // call_op_tests.rs 12-14/34-85, subscription_tests.rs 59-75/183-403,
  // group_by_tests.rs 16-29/42-96, repo_ops_tests.rs 36-81/94-301).
  'DeleteOp', 'CallOp', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp', // SubscriptionSource: C4m adapter family
  // Round C4j: the struct closing over the C4F base58 addition
  // `SchemaMigrationTarget` (mirror of `../nested-seeds.ts`; the
  // STATUS_NUMERIC payload, schema_migration_admin_op_tests.rs 158-163,
  // pins its bytes).
  'SchemaMigrationStatusRequest',
  // Round C4j2: `ConstraintsDto` closes over the C4c-1 addition `NumDto`;
  // `CreateIndexOp` carries the exact `Vec<Vec<String>>` member form
  // (create_index_op_tests.rs MINIMAL_NUMERIC 92-103, FULL_NUMERIC 139-162).
  'ConstraintsDto', 'CreateIndexOp',
  // Round C4k mirror: `Select` rides the C4j2 addition `SelectItem`; its
  // exact bytes are the `Select::all()` sub-frame of the ReadQuery golden
  // (read_query_tests.rs NUMERIC bytes 10-15 `82 00 91 00 01 c2`). The
  // owner budget decision moved the derived `SLICE_DEPTH_BUDGET` 4 -> 5.
  'Select',
  // Round C4k remainder mirrors: `ReadQuery` rides the C4j2 additions
  // `Select`/`Pagination` plus the seeded `Temporal` (read_query_tests.rs
  // 21-432: smallest 15 B / nested 58 B / full 162 B NUMERIC + 432 B NAMED);
  // `QueryResult` rides the C4gh addition `DdlOpState` plus the exact
  // `Option<Vec<u64>>` versions form (query_result_tests.rs 44-279).
  'ReadQuery', 'QueryResult',
  // Round fkts5: `InsertOp` is `hand_written` (`strict_numeric_keys`, the
  // tombstone member 1); execute_oracle_tests.rs ENTRY_I_NUMERIC pins its
  // values slot (mirror of `../nested-seeds.ts` STRUCT_ORACLE_SEEDS).
  'InsertOp',
  // Round C4l mirrors: `ReplRepoInfo` rides the exact `Option<[u8; 16]>`
  // lineage-id member (repl_response_tests.rs Hello goldens); the five
  // adapter-owned C4l types mirror the `../nested-seeds.ts` additions
  // (`batch_response_tests.rs`, `schema_migration_*_tests.rs` literals).
  'ReplRepoInfo', 'ReplTableInfo',
  'BatchResponse', 'SchemaMigrationSubmission', 'SchemaMigrationMetadata', 'SchemaMigrationFunctionDependencies', 'SchemaMigrationOp',
  'InsertConflict', // round numeric-fktsgen: target is the Vec<IdPath> widening.
  'MetricSample', 'MetricBucket', 'MetricQuantile', // #2831: `f64` members (vector `dbresponse-server-metrics`).
]);
// Round C4f item 4 addition-gate mirror (of `C4F_SLICE_ADDITIONS` in
// `../nested-seeds.ts`): a struct closing over `StatusRepository` OR the
// base58 addition `SchemaMigrationTarget` (audit fix: without the second
// entry `SchemaMigrationStatusRequest` silently rides the base58 closure) needs
// its own `STRUCT_ORACLE_SEEDS` entry.
const C4F_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['StatusRepository', 'SchemaMigrationTarget']);
// Round grammar seeds (mirror of `../nested-seeds.ts`).
const DOUBLE_OPTION_STRUCT_SEEDS: ReadonlySet<string> = new Set(['BufferConfigPatch']);
const TUPLE_PAIR_STRUCT_SEEDS: ReadonlySet<string> = new Set(['InternerDelta', 'ReplicatedEvent']);
const GRAMMAR_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['BufferConfigPatch']);
// Round C4f base58-member seeds (independent mirror of
// `BASE58_MEMBER_STRUCT_SEEDS` in `../nested-seeds.ts`; the pinning oracles
// are cited there).
const BASE58_MEMBER_STRUCT_SEEDS: ReadonlySet<string> = new Set([
  'SchemaMigrationTarget', 'DdlOpStatus', 'DropIndexOp', 'RenameIndexOp', 'CorruptRecordRef',
  // Round C4k remainder mirror: the `QueryResult.op_id` option base58 member.
  'QueryResult',
]);
// The exact base58 member forms the closed rule covers (mirror of
// `BASE58_WITH_FACTS` in `../nested-seeds.ts`): fact value → exact type.
const BASE58_WITH_FACTS: Readonly<Record<string, string>> = {
  'crate::wire::record_id_string': 'RecordId',
  id_as_base58_string: 'RecordId',
  'crate::wire::record_id_string::option': 'Option<RecordId>',
  // Round C4j2: the `Pagination::After` after_id option base58 `with` fact
  // (pagination_tests.rs 25-63), pinned by the After goldens.
  opt_record_id_base58: 'Option<RecordId>',
};
// Audit hardening mirror (of `BASE58_MEMBER_FIELD_SEEDS` in
// `../nested-seeds.ts`): the exact parent + field wire + `with` fact +
// member type allowlist behind `BASE58_MEMBER_STRUCT_SEEDS`.
const BASE58_MEMBER_FIELD_SEEDS: Readonly<Record<string, Readonly<Record<string, { readonly fact: string; readonly type: string }>>>> = {
  SchemaMigrationTarget: { database_identity: { fact: 'crate::wire::record_id_string', type: 'RecordId' } },
  DdlOpStatus: { op_id: { fact: 'crate::wire::record_id_string', type: 'RecordId' } },
  DropIndexOp: { request_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' } },
  RenameIndexOp: { request_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' } },
  CorruptRecordRef: { id: { fact: 'id_as_base58_string', type: 'RecordId' } },
  QueryResult: { op_id: { fact: 'crate::wire::record_id_string::option', type: 'Option<RecordId>' } },
};
function fieldRidesBase58(field: { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }): boolean {
  // Exactly ONE `with` fact — a valid first fact never masks an unsupported
  // second one (mirror of `fieldRidesBase58Member` in `../generate-nested.ts`).
  const facts = (field.serde ?? []).filter((candidate) => candidate.name === 'with');
  if (facts.length !== 1) return false;
  return BASE58_WITH_FACTS[facts[0]!.value ?? ''] === field.type;
}
function base58FieldSeedsMatch(name: string, fields: readonly { readonly wire: string; readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[]): boolean {
  const seeds = BASE58_MEMBER_FIELD_SEEDS[name];
  if (seeds === undefined) return false;
  const riders = fields.filter(fieldRidesBase58);
  if (riders.length !== 1) return false; // any additional base58 member fails closed
  const rider = riders[0]!;
  const seed = seeds[rider.wire];
  if (seed === undefined) return false; // wrong base58 field name/form
  // Audit hardening: each pinned wire of the seed must occur EXACTLY ONCE in
  // the parent's ENTIRE fields list — not only among the base58 riders — and
  // that exact sole field must carry the pinned member type and the single
  // allowed `with` fact. A duplicate of the pinned field wire with a
  // non-base58 type (no `with`) therefore fails closed too.
  for (const wire of Object.keys(seeds)) {
    const matches = fields.filter((field) => field.wire === wire);
    if (matches.length !== 1) return false;
    const sole = matches[0]!;
    const withFacts = (sole.serde ?? []).filter((fact) => fact.name === 'with');
    if (sole.type !== seed.type || withFacts.length !== 1 || withFacts[0]!.value !== seed.fact) return false;
  }
  return rider.type === seed.type &&
    (rider.serde ?? []).filter((fact) => fact.name === 'with').every((fact) => fact.value === seed.fact);
}
// Round grammar fail-closed enum gate (independent mirror of
// `../nested-seeds.ts` `EXT_ENUM_VARIANT_FORM_SEEDS`/`EXT_ENUM_BOX_MEMBER_SEEDS`):
// exact `Enum::variant` keys whose variant members ride one of the widened
// member forms, and the EXACT enum+variant+field+type map of the recursive
// `Box<SelectExpr>` members (round C4f item 3, audit-hardened).
const EXT_ENUM_VARIANT_FORM_SEEDS: ReadonlySet<string> = new Set([
  'SelectExpr::add', 'SelectExpr::sub', 'SelectExpr::mul', 'SelectExpr::div',
  // Round C4j2: the `Pagination::After` variant rides the closed base58
  // `opt_record_id_base58` member form.
  'Pagination::After',
]);
const EXT_ENUM_BOX_MEMBER_SEEDS: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  'SelectExpr::add': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' },
  'SelectExpr::sub': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' },
  'SelectExpr::mul': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' },
  'SelectExpr::div': { left: 'Box<SelectExpr>', right: 'Box<SelectExpr>' },
};
/**
 * Round C4f audit fix (edge case 1): the GENERIC closed
 * `EXT_ENUM_BOX_MEMBER_SEEDS` key completeness for one enum — every seed key
 * of THIS enum must have exactly one struct-shape variant. Enforced BEFORE
 * the generic all-unit enum selection branch in `sliceSelection`, so a
 * `SelectExpr` mutation from named to all-unit cannot bypass Box-variant
 * completeness into the all-unit enum table (mirror of `generate-nested.ts`).
 */
function boxEnumSeedsComplete(name: string, variants: readonly { readonly wire: string; readonly shape: string }[]): boolean {
  for (const key of Object.keys(EXT_ENUM_BOX_MEMBER_SEEDS)) {
    if (!key.startsWith(`${name}::`)) continue;
    const matches = variants.filter((variant) => variant.wire === key.slice(name.length + 2));
    if (matches.length !== 1 || matches[0]!.shape !== 'struct') return false;
  }
  return true;
}
const PINNED_SKIP_VALUES = new Set(['Option::is_none', 'is_false', 'Vec::is_empty', 'FkAction::is_no_action', ...QUALIFIED_SKIP_VALUES]);
// Round C4j2: the pinned named-default functions (mirror of `DEFAULT_FNS` in
// `../nested-seeds.ts` and of `PINNED_DEFAULT_FNS` in `./ids-drift.test.ts`;
// the ten `BatchLimits` functions of `src/ops/batch/req/batch_limits.rs` are
// pinned by `execute_oracle_tests.rs` 200-220/618-632).
const PINNED_DEFAULT_FNS: ReadonlySet<string> = new Set([
  'default_repo', 'default_query_version', 'default_max_queries', 'default_max_dependency_depth',
  'default_max_execution_time_secs', 'default_max_result_size', 'default_max_nesting_depth', 'default_max_iterations',
  'default_max_total_queries', 'default_max_total_work', 'default_max_page_size', 'default_max_offset',
  // Round C4k remainder mirror: `default_select` (read_query.rs 51-53,
  // `Select::all()`; pinned by the ReadQuery goldens, read_query_tests.rs).
  'default_select',
]);

/** Structural admissibility of an externally tagged enum candidate (mirror). */
function extEnumAdmissible(name: string, entry: SnapshotType, slice: ReadonlySet<string>): boolean {
  for (const fact of entry.serde ?? []) {
    if (fact.name === 'flatten') return false;
  }
  const variants = entry.variants ?? [];
  if (variants.length === 0) return false;
  // Round C4f item 3 audit hardening (enum completeness, GENERIC over the
  // closed map keys): every `EXT_ENUM_BOX_MEMBER_SEEDS` key of THIS enum must
  // have exactly one struct-shape variant — a missing, duplicated, or to
  // unit/newtype mutated seeded arithmetic variant fails closed.
  if (!boxEnumSeedsComplete(name, variants)) return false;
  return variants.every((variant) => {
    if (variant.shape === 'unit') return true;
    if (variant.shape !== 'struct' && variant.shape !== 'newtype') return false;
    const fields = variant.fields ?? [];
    if (fields.length === 0) return false;
    const seedKey = `${name}::${variant.wire}`;
    const boxSeeds = EXT_ENUM_BOX_MEMBER_SEEDS[seedKey];
    // Zero-trust completeness (mirror of `../generate-nested.ts` `extEnumAdmissible`):
    // a seeded variant must carry the EXACT complete member set — exactly one
    // field per pinned wire with the exact raw type and NO other members — so
    // a deleted, duplicated, renamed or extra member fails closed even though
    // a surviving member would individually pass the per-field gate below.
    if (boxSeeds !== undefined) {
      const seedWires = Object.keys(boxSeeds);
      if (fields.length !== seedWires.length) return false;
      for (const wire of seedWires) {
        const matches = fields.filter((field) => field.wire === wire);
        if (matches.length !== 1 || matches[0]!.type !== boxSeeds[wire]) return false;
      }
    }
    return (
      fields.every((field) => memberAdmissible(field, slice)) &&
      fields.every((field) => {
        if (field.type === 'Box<SelectExpr>') {
          // Audit hardening: the EXACT pinned field wire + raw member type
          // only (mirror of `../generate-nested.ts` `extEnumAdmissible`).
          return boxSeeds !== undefined && boxSeeds[field.wire] === field.type;
        }
        if (boxSeeds !== undefined) return false; // a seeded variant carries ONLY the pinned Box members
        return !(
          (field.type === 'Option<Option<u64>>' &&
            (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) ||
          field.type === 'Vec<(u64, String)>' ||
          fieldRidesBase58(field)
        ) || EXT_ENUM_VARIANT_FORM_SEEDS.has(seedKey);
      }) &&
      // Round C4hi fail-closed enum gate (independent mirror of
      // `../generate-nested.ts`): a variant member riding the exact
      // `Vec<FieldPath>` widening joins ONLY through its own owner/member
      // pair seed — the key `${enumName}::${variant.wire}.${field.wire}` in
      // the SAME closed seed set as the plain-struct pair gate above
      // (`VEC_FIELD_PATH_MEMBER_SEEDS`, exactly `GroupBy.fields` today, so
      // no enum-variant member is seeded and this admits nothing).
      fields.every(
        (field) =>
          field.type !== 'Vec<FieldPath>' ||
          VEC_FIELD_PATH_MEMBER_SEEDS.has(`${name}::${variant.wire}.${field.wire}`),
      )
    );
  });
}

/** The member rule mirror of `../generate-nested.ts` (C4c-1/C4c-2 shape).
 * Generic over the field row so the tests' narrow helper rows (and any
 * snapshot-derived row) are accepted without strict excess-property
 * complaints; only the members read below are constrained. */
export function memberAdmissible<F extends {
  readonly wire?: string;
  readonly type: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
}>(field: F, slice: ReadonlySet<string>): boolean {
  const facts = field.serde ?? [];
  for (const fact of facts) {
    if (fact.name === 'flatten') return false;
    // Round grammar: the pinned double-option rule on the exact type is a
    // pinned byte rule (see `../nested-seeds.ts`).
    const pinnedDoubleOption =
      fact.value === 'deserialize_double_option' && field.type === 'Option<Option<u64>>';
    if (
      fact.name === 'deserialize_with' &&
      fact.value !== 'deserialize_tx_isolation' &&
      !pinnedDoubleOption &&
      // Round C4j2: the closed decode-only validators are pinned byte rules.
      PINNED_DESERIALIZE_WITH[fact.value ?? ''] !== field.type
    ) {
      return false;
    }
    // Round numeric-fkts20 mirror (of `memberTag` in `../generate-nested.ts`):
    // a `serialize_with` fact is a pinned byte rule ONLY in the closed
    // serde_bytes bin form on the exact `Vec<u8>` (the `FilterValue::Binary`
    // member); any other one fails closed.
    if (
      fact.name === 'serialize_with' &&
      !(fact.value === 'serde_bytes::serialize' && field.type === 'Vec<u8>')
    ) {
      return false;
    }
    if (fact.name === 'skip_serializing_if' && (fact.value === undefined || !PINNED_SKIP_VALUES.has(fact.value))) return false;
    // Round C4j2: the pinned named-default functions (mirror of `DEFAULT_FNS`
    // in `../nested-seeds.ts`; the bare-default pinning below mirrors
    // `defaultLiteral` there — see `PINNED_DEFAULT_FNS`).
    if (fact.name === 'default' && fact.value !== undefined && !PINNED_DEFAULT_FNS.has(fact.value)) return false;
    // Round C4j2: a BARE `default` is pinned exactly when `defaultLiteral`
    // pins it — `Option` (null), `Vec` ([]), `bool`/integer/`usize` (0),
    // `String` (''), or a pinned `#[default]` enum. The `Vec` wrapper is
    // detected on the OPTION-STRIPPED type (mirror of `unwrap` in
    // `../generate-nested.ts`: one `Option` strip, then ONE `Vec` test), so a
    // bare default on a `Vec<FilterValue>` member is recognized as pinned `[]`
    // and `SelectItem` stays in the mirror slice, matching the generator.
    if (fact.name === 'default' && fact.value === undefined) {
      const optionMatch = /^Option<(.+)>$/.exec(field.type);
      const optionStripped = optionMatch !== null ? optionMatch[1]! : field.type;
      const vecMatch = /^Vec<(.+)>$/.exec(optionStripped);
      const isVec = vecMatch !== null;
      const inner = isVec ? vecMatch[1]! : optionStripped;
      const isOption = /^Option<(.+)>$/.test(field.type);
      const pinnedBare =
        isOption ||
        isVec ||
        inner === 'bool' ||
        inner === 'String' ||
        inner === 'usize' ||
        /^[ui](8|16|32|64)$/.test(inner) ||
        inner === 'FkAction' ||
        inner === 'UpdateReturnMode' ||
        inner === 'ReplDirection' ||
        inner === 'ReplMode' ||
        inner === 'OrderDirection' || // round C4gh: `#[default] asc`, `order_by_tests.rs` 23/26/75-86
        inner === 'EventMask' || // round C4hi: `#[default] All`, `subscription_tests.rs` 103-107
        inner === 'Pagination' || // round C4k remainder: `#[default] None`, the ReadQuery skip (read_query_tests.rs SMALLEST_NUMERIC)
        inner === 'Temporal'; // round C4k remainder: `#[default] Latest`, the ReadQuery skip (temporal.rs 26-31)
      if (!pinnedBare) return false;
    }
    // Mirror of `memberTag`'s pinned `with` rules: serde_bytes on the exact
    // `Vec<u8>`, and (C4c-2 continuation) `record_id_wire` on `RecordId`.
    if (
      fact.name === 'with' &&
      !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>') &&
      !(fact.value === 'record_id_wire' && shortName(field.type) === 'RecordId') &&
      // Round C4f: the closed base58 `RecordId` member forms (mirror of
      // `memberTag` in `../generate-nested.ts`; audit hardening: the WHOLE
      // field must be an exact single-fact rider).
      !fieldRidesBase58(field) && !fieldRidesPinnedWith(field)
    ) {
      return false;
    }
  }
  let type = field.type;
  const optionMatch = /^Option<(.+)>$/.exec(type);
  if (optionMatch !== null) type = optionMatch[1]!;
  if (field.type === 'Option<Option<u64>>' && facts.some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) return true;
  if (newtypeTerminal(type) || /^\[String; \d+\]$/.test(type) || /^\[u8; \d+\]$/.test(type)) return true;
  if (type === 'Vec<u8>') return facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes');
  if (field.type === 'Vec<(u64, String)>') return true; // round grammar
  // Round C4k remainder: the exact `Option<Vec<u64>>` member form (the
  // `QueryResult.versions` member; query_result_tests.rs FULL goldens).
  if (field.type === 'Option<Vec<u64>>') return true;
  // Round C4f item 3: the EXACT recursive member of the SelectExpr
  // Add/Sub/Mul/Div variants (mirror of `memberTag` in
  // `../generate-nested.ts`; select_expr_tests.rs lines 58-113 pin the
  // bytes). Audit hardening: the check is on the RAW member type text —
  // `Option<Box<SelectExpr>>` is NOT the exact type and fails closed below.
  if (field.type === 'Box<SelectExpr>') return true;
  const vecMatch = /^Vec<(.+)>$/.exec(type);
  const base = shortName(vecMatch === null ? type : vecMatch[1]!);
  // Round C4hi: the exact `Vec<FieldPath>` alias-element form (memberTag parity);
  // round numeric-fkts20: the exact `Vec<IdPath>` alias-element form too.
  if (field.type === 'Vec<FieldPath>' || field.type === 'Vec<IdPath>') return true;
  return (vecMatch === null && (base === 'FieldPath' || base === 'IdPath')) || slice.has(base) || ADAPTER_ORACLE_SEEDS.has(base) || base === 'QueryResultValue';
}

// Import-time selection: MUST stay below every const `sliceSelection()` reads (TDZ).
export const SLICE = sliceSelection();
