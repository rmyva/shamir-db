/**
 * Round C4j2 (task #2140) pinned member-fact tables, split out of
 * `./generate-nested.ts` to keep that file within its 1000-line budget. The
 * mirrors (`ids/__tests__/adapter-mirror.ts`, `ids/__tests__/ids-drift.test.ts`)
 * restate these closed lists on purpose and must agree line by line.
 *
 * This module now also hosts the shared low-level member/classification
 * layer of the nested slice generator (the snapshot shape types, the
 * fail-closed member predicates, the type classifiers, `memberTag`,
 * `defaultLiteral`, `memberRowText`, `ADAPTER_OWNED_ALL`) and the closed
 * `EXT_ENUM_ORACLE_SEEDS` list — moved here from `./generate-nested.ts` /
 * `./nested-seeds.ts` along the same budget seam. Pure refactor: no byte
 * rule and no emitted text changes; `./generate-nested.ts` re-exports the
 * public members and `./nested-seeds.ts` re-exports the seed list.
 */
import {
  BASE58_MEMBER_FIELD_SEEDS,
  BASE58_WITH_FACTS,
  C4C1_SLICE_ADDITIONS,
  C4F_SLICE_ADDITIONS,
  C4GH_SLICE_ADDITIONS,
  DEFAULT_FNS,
  ENUM_DEFAULTS,
  EXT_ENUM_BOX_MEMBER_SEEDS,
  FIXED_BYTE_ARRAY,
  FIXED_STRING_ARRAY,
  GRAMMAR_SLICE_ADDITIONS,
  MEMBER_TYPE_ALIASES,
  OPTIONAL_BIN_MEMBER_SEEDS,
  PINNED_DESERIALIZE_WITH,
  QUALIFIED_SKIP_VALUES,
  VEC_VEC_STRING_MEMBER_SEEDS,
} from './nested-seeds.js';
import { C4K_ADAPTER_ORACLE_SEEDS } from '../c4k-seeds.js';
import { C4L_ADAPTER_ORACLE_SEEDS, C4L_ROOT_ENUM_ADAPTER_NAMES, C4M_ADAPTER_ORACLE_SEEDS } from '../c4l-seeds.js';

export { PINNED_DESERIALIZE_WITH, QUALIFIED_SKIP_VALUES, VEC_VEC_STRING_MEMBER_SEEDS };


/**
 * Round C4j2 closure-gate: the CLOSED list of the round's OWN slice
 * additions. A plain struct whose membership closes over one of these types
 * is a widened-fact rider (the same rule as `C4C1_SLICE_ADDITIONS` /
 * `C4GH_SLICE_ADDITIONS` / `C4F_SLICE_ADDITIONS`): it joins the slice ONLY
 * through its own `STRUCT_ORACLE_SEEDS` entry, and an unpinned rider fails
 * closed and stays out. Riders today: `Select` closes over the newly seeded
 * ext enum `SelectItem` (the `Select::all()` sub-frame of
 * `read_query_tests.rs` NUMERIC bytes 10-15); round C4k first BLOCKED it on
 * the depth budget and then ADMITTED it once the owner decision moved the
 * derived `SLICE_DEPTH_BUDGET` from 4 to 5 (seeded in
 * `STRUCT_ORACLE_SEEDS`). Round C4k remainder: `ReadQuery` is ADMITTED too —
 * the oracle f1ec38025 pins its full reached shape (smallest 15 B / nested
 * 56 B / full 162 B NUMERIC and the 432 B NAMED frame, with the `Temporal`
 * ext enum, the `Pagination::is_none` / `Temporal::is_latest` / `is_false`
 * skip predicates and the `default_select` fn all byte-pinned by that
 * frame) — and `QueryResult` joins with the `std::ops::Not::not` skip
 * predicate, the exact `Option<Vec<u64>>` versions form and the base58
 * `op_id` (all pinned by `query_result_tests.rs` 44-279), closing
 * `Pagination`'s own slice closure.
 */
export const C4J2_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['Pagination', 'SelectItem']);

/**
 * Round batch-l O8 (tasks #2030/#2072): the CLOSED write-slot operand helper
 * pairs the snapshot's write-op members carry (`types.rs` 102-103, 146-147,
 * 186-194; `serialize_with`/`deserialize_with` on exactly these four
 * `Type.member` keys, value = `[raw member type, serialize fn, deserialize
 * fn]`). `ops/write/operand.rs` 23 (non-wire passthrough) and the literal
 * fall-through prove a LITERAL value's bytes are identical to the plain
 * `QueryValue` / `Vec<QueryValue>` member form — the helpers only change how
 * marker maps (`$ref`/`$fn`/...) are encoded — so these members stay in the
 * slice with the facts recorded in the emitted `serde` rows. A
 * `deserialize_values`/`deserialize_value` fact on any OTHER member (or a
 * changed raw type on these keys) fails closed. The mirrors
 * (`ids/__tests__/adapter-mirror.ts`, `ids/__tests__/ids-drift.test.ts`)
 * restate this list independently.
 */
export const PINNED_WRITE_SLOT_OPERAND_HELPERS: Readonly<Record<string, readonly [string, string, string]>> = {
  'InsertOp.values': ['Vec<QueryValue>', 'serialize_values', 'deserialize_values'],
  // Round numeric-fktsgen (task #2331): the write-slot members retyped to DVal
  // (types.rs UpdateOp.set / SetOp.key / SetOp.value: serialize_write_dval /
  // deserialize_write_dval, operand.rs 292-306; the hooks validate only, the
  // wire bytes are the plain DVal tree).
  'UpdateOp.set': ['crate::write::DVal', 'serialize_write_dval', 'deserialize_write_dval'],
  'SetOp.key': ['crate::write::DVal', 'serialize_write_dval', 'deserialize_write_dval'],
  'SetOp.value': ['crate::write::DVal', 'serialize_write_dval', 'deserialize_write_dval'],
  // Round numeric-fkts20: the `CreateIndexOp.functional_args` literal-dval
  // operand pair (index_ops.rs serialize_with 195-199, deserialize_with 260):
  // the member is the `Option<Vec<QueryValue>>` literal-dval operand slot, admitted
  // on its exact member key and raw type only.
  'CreateIndexOp.functional_args': ['Option<Vec<QueryValue>>', 'crate::ops::write::operand::serialize_literal_dvals', 'deserialize_nonnull_literal_dvals'],
  // Round numeric-fktsgen: `ConstraintsDto.one_of` is `Option<Vec<DVal>>`
  // with the operand literal-dval pair (schema_ops.rs 86/253, operand.rs 255)
  // and `InsertConflict.target` is `Vec<IdPath>` with the validation-only
  // serialize_targets / deserialize_targets pair (insert_conflict.rs 19-22);
  // both hooks are wire-neutral on their exact raw member type.
  'ConstraintsDto.one_of': ['Option<Vec<DVal>>', 'crate::ops::write::operand::serialize_literal_dvals', 'crate::ops::write::operand::deserialize_literal_dvals'],
  'InsertConflict.target': ['Vec<IdPath>', 'serialize_targets', 'deserialize_targets'],
};

/**
 * Round SW6a (#459, report 451 §2): the pinned member-id facts of the
 * three independent subscription roots — the generator mirror of the
 * lane-6 registration. These are the separate push struct / union facts
 * the snapshot now carries (roots `DbRequest`/`DbResponse` are unchanged,
 * so `ids.gen.ts` does not move; the push struct and the two unions are
 * deliberately NOT slice members — their hand-written strict readers live
 * in `adapters/impl/c4k/subscription/` — so `nested.gen.ts` gains only the
 * derived `ReactiveError` struct row). Member ids:
 * - `SubscriptionPush`: `{0 kind, 1 sub, 2 seq, 3 data?:bin, 4 gap_at?}`;
 *   the data member rides the raw-bin adapter (bins only, absent means
 *   omitted, never nil).
 * - `SubscriptionData` union tags ARE declaration order: 0 Records,
 *   1 Keys, 2 ReactiveSuccess (the bare `BatchResponse`), 3 ReactiveError.
 * - `SubscriptionResultValue` union tags deliberately SKIP the record-only
 *   hole 0..=8 and are NOT the declaration order: 9 SubscribeGrant
 *   (`{0 subscription_grant, 1 sources_count, 2? sub, 3? error}`),
 *   10 UnsubscribeGrant (`{0 unsubscribe_grant, 1 sub_id}`).
 * - `PushKind` ids ARE declaration order: Event 0, Gap 1, SlowConsumer 2,
 *   Ready 3, Closed 4; `SubscriptionDataOp` reuses the `ChangeOpKind`
 *   discriminants (Put 0, Delete 1).
 */
export const SUBSCRIPTION_PUSH_FIELDS: readonly {
  readonly id: number;
  readonly name: string;
  readonly type: string;
  readonly optional: boolean;
}[] = [
  { id: 0, name: 'kind', type: 'PushKind', optional: false },
  { id: 1, name: 'sub', type: 'u64', optional: false },
  { id: 2, name: 'seq', type: 'u64', optional: false },
  { id: 3, name: 'data', type: 'bin(SubscriptionData)', optional: true },
  { id: 4, name: 'gap_at', type: 'u64', optional: true },
];

export const SUBSCRIPTION_DATA_TAGS: Readonly<Record<string, number>> = {
  Records: 0,
  Keys: 1,
  ReactiveSuccess: 2,
  ReactiveError: 3,
};

export const SUBSCRIPTION_RESULT_VALUE_TAGS: Readonly<Record<string, number>> = {
  Subscribe: 9,
  Unsubscribe: 10,
};

export const PUSH_KIND_IDS: Readonly<Record<string, number>> = {
  Event: 0,
  Gap: 1,
  SlowConsumer: 2,
  Ready: 3,
  Closed: 4,
};
/**
 * Round C4f audit fix (edge case 1): the GENERIC closed
 * `EXT_ENUM_BOX_MEMBER_SEEDS` key completeness for one enum — every seed key
 * of THIS enum must have exactly one struct-shape variant (missing,
 * duplicated, or to unit/newtype mutated seeded arithmetic variant fails).
 * It is enforced BEFORE the generic all-unit enum selection branch in
 * `selectSliceTypes`, so a `SelectExpr` mutation from named to all-unit can
 * no longer bypass Box-variant completeness into `SLICE_ENUMS` (and the
 * same gate inside `extEnumAdmissible` keeps the named form excluded).
 */
export function boxEnumSeedsComplete(
  name: string,
  variants: readonly { readonly wire: string; readonly shape: string }[],
): boolean {
  for (const key of Object.keys(EXT_ENUM_BOX_MEMBER_SEEDS)) {
    if (!key.startsWith(`${name}::`)) continue;
    const matches = variants.filter((variant) => variant.wire === key.slice(name.length + 2));
    if (matches.length !== 1 || matches[0]!.shape !== 'struct') return false;
  }
  return true;
}
/** Exact owner/field-wire + member type + single `with` fact allowlist behind `OPTIONAL_BIN_MEMBER_SEEDS`; any unseeded owner key or mutated/extra fact fails closed. */
export function fieldRidesOptionalBin(field: SnapshotField, memberKey?: string): boolean { if (memberKey === undefined) return false; const seed = OPTIONAL_BIN_MEMBER_SEEDS[memberKey]; const facts = (field.serde ?? []).filter((fact) => fact.name === 'with'); return seed !== undefined && field.type === seed.type && facts.length === 1 && facts[0]!.value === seed.fact; }

/**
 * Round numeric-fkts16d (task #2353, chunk 1): the CLOSED bin16 member-fact
 * table behind the interner control-op admission. `Inc` is the opaque
 * 16-byte dictionary-instance token and the hand-written numeric codec
 * emits/accepts it as a MessagePack BIN16 (`0xc4 0x10`), NOT the generic
 * `byte-array` array-of-integers grammar — pinned byte for byte by
 * crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/batch_op/batch_op_tests.rs
 * lines 831–851 (`InternerDump` member 2 and `InternerTouch` member 2
 * encode `0xc4 0x10` + SAMPLE_INC). The exact owner keys only: an unseeded
 * `[u8; 16]` member keeps the `byte-array` tag (fail closed).
 */
export const BIN16_MEMBER_SEEDS: Readonly<Record<string, { readonly type: string }>> = {
  'InternerTouchOp.incarnation': { type: '[u8; 16]' },
  'InternerDumpOp.incarnation': { type: 'Option<[u8; 16]>' },
};

/** Exact owner/type allowlist behind `BIN16_MEMBER_SEEDS`; unseeded riders fail closed. */
export function fieldRidesBin16(field: SnapshotField, memberKey?: string): boolean {
  const seed = memberKey === undefined ? undefined : BIN16_MEMBER_SEEDS[memberKey];
  return seed !== undefined && field.type === seed.type;
}

/**
 * Round numeric-fkts16d (task #2353, chunk 1): the CLOSED strict-numeric
 * struct-oracle seeds of this round's OWN slice additions (`InternerDumpOp`
 * / `InternerTouchOp`), the fkts5 `STRUCT_ORACLE_SEEDS` rule for
 * `hand_written` numeric codecs applied to the interner ops: both structs
 * join the STRUCT tables ONLY through this set plus their own pinned
 * admission (`impl: hand_written`, `strict_numeric_keys`, the exact member
 * facts), pinned by
 * crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/batch_op/batch_op_tests.rs
 * lines 831–851. An unseeded hand_written strict-numeric rider stays out.
 */
export const NUMERIC_CODEC_STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'InternerDumpOp',
  'InternerTouchOp',
]);

/**
 * Round numeric-fkts20: the CLOSED `hand_written` admission of the ONE
 * `deny_unknown_fields` (no `strict_numeric_keys`) hand-written DDL op this
 * round's snapshot retyped to the numeric `Vec<IdPath>` member form
 * (`CreateIndexOp`, `fields`/`include` -> `Vec<IdPath>`, index_ops.rs; each
 * IdPath is a NONEMPTY array of NONZERO u64 field ids,
 * `read/core/field_path.rs` — strings/bytes/zero refused). It is pinned byte
 * for byte by its converted exact-byte oracle
 * crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/ddl_side/create_index_op_tests.rs
 * (MINIMAL_NUMERIC 30-45, FULL_NUMERIC 49-83). The set is deliberately
 * ONE member (NOT the wider fkts17 three-member set): an unseeded
 * `hand_written` deny_unknown_fields rider fails closed exactly like the
 * `NUMERIC_CODEC_STRUCT_ORACLE_SEEDS` rule above, and the `Vec<IdPath>`
 * member form admits NO other snapshot type (no other snapshot member rides
 * `Vec<IdPath>` or a bare `IdPath`).
 */
export const HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'CreateIndexOp',
]);

/** Round numeric-fktsgen (task #2331): the CLOSED hand-written ext-enum seeds
 * whose numeric wire grammar is the plain externally tagged table grammar
 * (the refreshed snapshot marks them hand_written because the Rust impl checks
 * numeric mode explicitly; their variants/members still follow the slice
 * table rules). */
export const HAND_WRITTEN_EXT_ENUM_SEEDS: ReadonlySet<string> = new Set([
  'SelectItem', 'SelectExpr', 'AggregateField', 'SelectExprValue',
]);

/** Round numeric-fktsgen (task #2331): the CLOSED hand-written plain-struct
 * seeds walked by the generic slice codec (hand-written numeric Rust impls
 * with the exact indexed member-map plain-struct grammar). */
export const PLAIN_HAND_WRITTEN_STRUCT_SEEDS: ReadonlySet<string> = new Set([
  'UpdateSelect', 'DeleteSelect', 'InsertSelect', 'ReadQuery', 'Select',
  'GroupBy', 'OrderBy', 'OrderByItem', 'ForeignKeyDto', 'CompareDto',
  'UpdateOp', 'SetOp', 'DeleteOp',
]);

/** Round numeric-fktsgen (task #2331): the closed `with` fact allowlist on the
 * exact raw member type: the wire-neutral validation hook `pagination_key`
 * (`Pagination::After.key`, limit.rs 171-210) and the scope fence
 * `scope_table_wire` (`DbRequest::CreateCursor`/`GetRecord` member 4,
 * db_message.rs), whose bytes `root/request.ts` owns. */
export const PINNED_WITH_FACTS: Readonly<Record<string, string>> = {
  pagination_key: 'Vec<DVal>',
  scope_table_wire: 'Vec<ScopeTable>',
};

/** Round numeric-fktsgen (task #2331): the closed hand-written custom numeric codec seeds joining `SLICE_ADAPTERS` (bespoke byte rules, never table grammar). */
export const CUSTOM_ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set(['DVal', 'WireFault']);
export const CUSTOM_ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = { DVal: 'dval', WireFault: 'wire-fault' };
/** Round numeric-fktsgen (task #2331): refreshed-snapshot `impl` overrides of the C4l/C4m adapter seeds (Rust promoted them to hand_written numeric codecs). */
export const ADAPTER_IMPL_OVERRIDES: Readonly<Record<string, string>> = { BatchResponse: 'hand_written', BatchRequest: 'hand_written', SubBatchOp: 'hand_written' };
/** Round numeric-fktsgen (task #2331): closed opaque hand-written member types whose field wire is owned by the root codec override (`QueryResult.value` raw QueryResultValue, root/nested.ts; the scope fence `ScopeTable`, root/request.ts), not a generated table or adapter. */
export const OPAQUE_HANDWRITTEN_MEMBER_TYPES: ReadonlySet<string> = new Set(['QueryResultValue', 'ScopeTable']);

/** The EXTENDED closed adapter-owned set for member resolution: the C4k
 * adapter list (which itself extends the C4c-2 base list with
 * `FieldRuleDto`/`QueryRecord`) plus the C4l adapter-owned structs and the
 * root-enum family. The C4k hand_written check keeps its OWN narrow list
 * membership via `C4K_ADAPTER_ORACLE_SEEDS`. */
export const ADAPTER_OWNED_ALL: ReadonlySet<string> = new Set([
  ...C4K_ADAPTER_ORACLE_SEEDS, ...CUSTOM_ADAPTER_ORACLE_SEEDS,
  ...C4L_ADAPTER_ORACLE_SEEDS,
  ...C4M_ADAPTER_ORACLE_SEEDS,
  ...Object.keys(C4L_ROOT_ENUM_ADAPTER_NAMES),
]);

export interface SnapshotSerdeFact {
  readonly name: string;
  readonly value?: string;
}
/** Snapshot type entry (only the members the generator reads). */
export interface SnapshotType {
  readonly kind?: string;
  readonly verdict?: string;
  readonly impl?: string;
  readonly serde?: readonly SnapshotSerdeFact[];
  readonly variants?: readonly {
    readonly id?: number;
    readonly wire: string;
    readonly shape: string;
    readonly fields?: readonly SnapshotField[];
  }[];
  readonly fields?: readonly SnapshotField[];
}
/** Snapshot field (only the members the generator reads). */
export interface SnapshotField {
  readonly wire: string;
  readonly type: string;
  readonly serde?: readonly SnapshotSerdeFact[];
  /** Fixed numeric member id of a `custom numeric codec` struct (fkts5). */
  readonly numeric_id?: number;
}
export interface Snapshot {
  readonly types: SnapshotTypes;
}
/** The `types` record of the parsed snapshot, keyed by Rust type name. */
export type SnapshotTypes = Readonly<Record<string, SnapshotType>>;

/** One row of the client's view of the dictionary (see `clientSnapshot`). */
interface ClientMember {
  /** The member type in the dictionary; any other text fails closed. */
  readonly wire: string;
  /** The member type of the client's table row. */
  readonly row: string;
  /** The serde facts of the row, where the dictionary's do not fit it. */
  readonly serde?: readonly SnapshotSerdeFact[];
}

const OPTIONAL_ALIAS: ClientMember = {
  wire: 'OutputSlot',
  row: 'Option<String>',
  serde: [{ name: 'default' }, { name: 'skip_serializing_if', value: 'Option::is_none' }],
};
const FIELD_TARGET: ClientMember = { wire: 'FieldTarget', row: 'FieldPath' };
const RETURNING_FIELDS: ClientMember = { wire: 'Option<Vec<FieldTarget>>', row: 'Option<Vec<String>>' };
const BOXED_FAULT: ClientMember = { wire: 'Box<crate::wire::WireFault>', row: 'WireFault' };

/**
 * Members whose bytes a hand-written codec of this client owns (the member
 * overrides of `root/nested.ts` and `root/payload.ts`). The dictionary states
 * their wire type; the generated row keeps the form that codec starts from.
 * Keys are `Type.member` or `Enum::variant.member`. The two boxed faults stand
 * here because a `Box` leaves no byte.
 */
export const CLIENT_MEMBERS: Readonly<Record<string, ClientMember>> = {
  'SelectItem::field.path': FIELD_TARGET,
  'SelectItem::field.alias': OPTIONAL_ALIAS,
  'SelectItem::aggregate.alias': OPTIONAL_ALIAS,
  'SelectItem::count_all.alias': OPTIONAL_ALIAS,
  'SelectItem::aggregate_fn.alias': OPTIONAL_ALIAS,
  'SelectItem::function.alias': OPTIONAL_ALIAS,
  'SelectItem::expr.alias': OPTIONAL_ALIAS,
  'SelectExpr::field.path': FIELD_TARGET,
  'AggregateField::Field.0': { wire: 'IdPath', row: 'FieldPath' },
  'GroupBy.fields': { wire: 'Vec<IdPath>', row: 'Vec<FieldPath>' },
  'OrderByItem.field': FIELD_TARGET,
  'OrderByItem.direction': { wire: 'OrderDirection', row: 'OrderDirection', serde: [{ name: 'default' }] },
  'UpdateSelect.fields': RETURNING_FIELDS,
  'DeleteSelect.fields': RETURNING_FIELDS,
  'InsertSelect.fields': RETURNING_FIELDS,
  'ForeignKeyDto.ref_field': { wire: 'IdPath', row: 'String' },
  'CompareDto.other': { wire: 'IdPath', row: 'Vec<String>' },
  'CreateIndexOp.functional_args': { wire: 'Option<Vec<DVal>>', row: 'Option<Vec<QueryValue>>' },
  'DbResponse::as_of_visibility_timeout.fault': BOXED_FAULT,
  'DbResponse::error.0': BOXED_FAULT,
};

/** What the dictionary holds and no generated table carries: the member
 * `root/nested.ts` adds to `GroupBy` itself, and the unit enums only typed
 * reply receipts carry (`adapters/impl/c4k/` reads those). */
export const CLIENT_UNTABLED: ReadonlySet<string> = new Set([
  'GroupBy.output_slots',
  'BufferConfigOpKind', 'FunctionTierKind', 'FunctionTierMode', 'FunctionUpgradeState',
  'RepoReplicationServe', 'RepoRetentionOverflow', 'RepoWalCommit',
]);

/**
 * The wire dictionary as the generators of this client read it: the dictionary
 * with `CLIENT_MEMBERS` retyped and `CLIENT_UNTABLED` left out. Both lists fail
 * closed: a name the dictionary no longer has, or a member of another type,
 * throws instead of hiding a change of the wire.
 */
export function clientSnapshot<T extends { readonly types: unknown }>(snapshot: T): T {
  const source: { readonly types: unknown } = snapshot;
  const pending = new Set([...Object.keys(CLIENT_MEMBERS), ...CLIENT_UNTABLED]);
  const rows = (owner: string, fields: readonly SnapshotField[]): readonly SnapshotField[] =>
    fields.flatMap((field) => {
      const key = `${owner}.${field.wire}`;
      if (CLIENT_UNTABLED.has(key)) {
        pending.delete(key);
        return [];
      }
      if (!Object.hasOwn(CLIENT_MEMBERS, key)) return [field];
      const member = CLIENT_MEMBERS[key]!;
      if (field.type !== member.wire) fail(`${key} is ${field.type} in the dictionary, the client's row expects ${member.wire}`);
      pending.delete(key);
      return [{ ...field, type: member.row, serde: member.serde ?? field.serde ?? [] }];
    });
  const types: Record<string, SnapshotType> = {};
  for (const [name, entry] of Object.entries(source.types as SnapshotTypes)) {
    if (CLIENT_UNTABLED.has(name)) {
      pending.delete(name);
      continue;
    }
    types[name] = {
      ...entry,
      ...(entry.fields === undefined ? {} : { fields: rows(name, entry.fields) }),
      ...(entry.variants === undefined ? {} : {
        variants: entry.variants.map((variant) =>
          variant.fields === undefined ? variant : { ...variant, fields: rows(`${name}::${variant.wire}`, variant.fields) }),
      }),
    };
  }
  if (pending.size > 0) fail(`the dictionary has no ${[...pending].join(', ')}`);
  return { ...snapshot, types };
}

/** The closed list of terminal tags, mirrored from `generate-ids.ts`. */
const TERMINAL_TAGS = new Set([
  'u8', 'u16', 'u32', 'u64', 'i8', 'i16', 'i32', 'i64', 'f64', 'bool', 'string', 'bytes', 'string-array',
]);
/** `skip_serializing_if` values the byte rule can pin (see the module doc). */
const SKIP_VALUES = new Set(['Option::is_none', 'is_false', 'Vec::is_empty', 'FkAction::is_no_action', ...QUALIFIED_SKIP_VALUES]); // round C4j2: the path-qualified `is_false` alias (ConstraintsDto)
/** The exact double-option member type the pinned rule covers (round grammar). */
export const DOUBLE_OPTION_TYPE = 'Option<Option<u64>>';
/** The exact tuple-pair member type the pinned rule covers (round grammar). */
export const TUPLE_PAIR_TYPE = 'Vec<(u64, String)>';

/**
 * Round grammar gates (task #2114): does this struct's membership ride one
 * of the two new member forms? Each form is seeded through its own closed
 * list (`DOUBLE_OPTION_STRUCT_SEEDS` / `TUPLE_PAIR_STRUCT_SEEDS`).
 */
export function structRidesDoubleOption(fields: readonly SnapshotField[]): boolean {
  return fields.some(
    (field) =>
      field.type === DOUBLE_OPTION_TYPE &&
      (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option'),
  );
}

export function structRidesTuplePair(fields: readonly SnapshotField[]): boolean {
  return fields.some((field) => field.type === TUPLE_PAIR_TYPE);
}
/**
 * Round C4f: the closed base58 `RecordId` member seed map — see
 * `BASE58_WITH_FACTS` / `BASE58_MEMBER_FIELD_SEEDS` in `./nested-seeds.ts`.
 */
export function fieldRidesBase58Member(field: SnapshotField): boolean {
  // Audit hardening: exactly ONE `with` fact must ride the field; a duplicated or
  // extra `with` fact makes it a non-rider and the struct loop then fails closed.
  const facts = (field.serde ?? []).filter((candidate) => candidate.name === 'with');
  if (facts.length !== 1) return false;
  return BASE58_WITH_FACTS[facts[0]!.value ?? ''] === field.type;
}
export function fieldRidesPinnedWith(field: SnapshotField): boolean { const facts = (field.serde ?? []).filter((candidate) => candidate.name === 'with'); return facts.length === 1 && PINNED_WITH_FACTS[facts[0]!.value ?? ''] === field.type; }

export function structRidesBase58Member(fields: readonly SnapshotField[]): boolean {
  return fields.some(fieldRidesBase58Member);
}

/** The exact allowlist behind `BASE58_MEMBER_STRUCT_SEEDS`; unseeded riders fail closed. */
export function base58FieldSeedsMatch(name: string, fields: readonly SnapshotField[]): boolean {
  const seeds = BASE58_MEMBER_FIELD_SEEDS[name];
  if (seeds === undefined) return false;
  const riders = fields.filter(fieldRidesBase58Member);
  if (riders.length !== 1) return false;
  const rider = riders[0]!;
  const seed = seeds[rider.wire];
  if (seed === undefined) return false;
  // Audit hardening: each pinned wire of the seed must occur EXACTLY ONCE in the
  // parent's ENTIRE fields list and that sole field must carry the pinned member type
  // and the single allowed `with` fact (a non-base58 duplicate fails closed).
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

/**
 * Round C4c-1 closure gate (extended round C4gh): does this struct's
 * membership depend on a widened fact (a `usize`/`f64`/fixed `[String; N]`
 * terminal, the C4gh-closed `FieldPath` alias, or a member whose base type
 * is one of the round's own C4c-1 or C4gh slice additions)? If so the
 * struct must be oracle-seeded (`STRUCT_ORACLE_SEEDS`) instead of silently
 * riding the widened closure.
 */
export function structNeedsOracleSeed(fields: readonly SnapshotField[], slice: ReadonlySet<string>): boolean {
  return fields.some((field) => {
    const { inner } = unwrap(field.type);
    const base = shortName(inner);
    if (base === 'usize' || base === 'f64' || FIXED_STRING_ARRAY.test(base)) return true;
    if (base === 'FieldPath' || field.type === 'Vec<Vec<String>>' || field.type === 'Vec<IdPath>') return true; // round C4gh alias; round C4j2 exact Vec<Vec<String>>; round numeric-fkts20 exact Vec<IdPath> (CreateIndexOp): each a widened fact
    // Round grammar: the two new member forms are widened facts themselves.
    if (structRidesDoubleOption([field]) || structRidesTuplePair([field])) return true;
    // Round C4d: the fixed-length BYTE array `[u8; N]` member grammar is a widened fact (`FIXED_BYTE_ARRAY`, the `SchemaMigrationPredecessor` checksum goldens) — the struct must be oracle-seeded.
    if (FIXED_BYTE_ARRAY.test(base)) return true;
    if (C4C1_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    if (C4GH_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    // Round C4f item 4: the adapter-membership slice addition `StatusRepository` is a widened fact of its own round: a struct closing over it must be oracle-seeded (`STRUCT_ORACLE_SEEDS`), like the two addition sets above.
    if (C4F_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    // Round C4j2: the round's OWN additions (`C4J2_SLICE_ADDITIONS`, ./pinned-member-facts.js) are widened facts — `Select` closes over the seeded `SelectItem`, `ReadQuery` over `Pagination`; unseeded riders fail closed.
    return GRAMMAR_SLICE_ADDITIONS.has(base) && slice.has(base) || C4J2_SLICE_ADDITIONS.has(base) && slice.has(base);
  });
}

/**
 * Round C4c-2 gate: does this struct's membership ride the adapter widening
 * (a member whose base type is adapter-owned)? If so the struct must be
 * oracle-seeded (`ADAPTER_MEMBER_STRUCT_SEEDS`) instead of silently riding
 * the widened closure.
 */
export function structRidesAdapterMembership(fields: readonly SnapshotField[]): boolean {
  // Round C4f: a member riding the closed base58 form resolves through the
  // new member tag (`memberTag` below), NOT through the runtime registry —
  // it is not an adapter-membership ride.
  return fields.some(
    (field) => ADAPTER_OWNED_ALL.has(shortName(unwrap(field.type).inner)) && !fieldRidesBase58Member(field),
  );
}

/** Unwrap one `Option`/`Vec` wrapper; returns the flags and the inner text. */
function unwrap(
  type: string,
): { option: boolean; vec: boolean; inner: string } {
  let option = false;
  let vec = false;
  let inner = type;
  const optionMatch = /^Option<(.+)>$/.exec(inner);
  if (optionMatch !== null) {
    option = true;
    inner = optionMatch[1]!;
  }
  const vecMatch = /^Vec<(.+)>$/.exec(inner);
  if (vecMatch !== null) {
    vec = true;
    inner = vecMatch[1]!;
  }
  return { option, vec, inner };
}

/** Terminal classification of a raw (possibly wrapped) type, C2 parity.
 * Round C4c-1: `usize` carries the `u64` tag (rmp-serde serializes a usize
 * exactly as a u64, pinned by the ActivityRow Session golden), and `f64` is
 * its own tag. */
export function terminalTag(type: string): string | undefined {
  if (type === 'bool') return 'bool';
  if (type === 'String') return 'string';
  if (type === 'Vec<String>') return 'string-array';
  if (type === 'usize') return 'u64';
  if (type === 'f64') return 'f64';
  if (/^[ui](8|16|32|64)$/.test(type)) return type;
  return undefined;
}

/** Rust-level terminal membership of an unwrapped base type (C2 parity).
 * Round C4c-1: `usize` and `f64` are terminal; a fixed-size `[String; N]`
 * string array is terminal with a pinned length. This check stays
 * terminal-only (the alias table is NOT consulted here); since round C4gh
 * the plain-struct membership check explicitly admits ONLY the closed
 * `FieldPath` alias (see `MEMBER_TYPE_ALIASES`) under the C4gh
 * oracle-seeded struct gate. */
function baseIsTerminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    base === 'usize' ||
    base === 'f64' ||
    FIXED_STRING_ARRAY.test(base) ||
    // Round C4d: the fixed-length BYTE array terminal (`[u8; N]`, the
    // msgpack array-of-integers grammar pinned by the predecessor goldens).
    FIXED_BYTE_ARRAY.test(base) ||
    /^[ui](8|16|32|64)$/.test(base)
  );
}

/** Rust type name of a path-carrying type text (`crate::x::Y` → `Y`). */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
}

/**
 * Struct-member eligibility matching `memberTag` EXACTLY: terminals wrapped in
 * a generic `Vec` are NOT admissible (memberTag would reject the emitted row)
 * except the `Vec<String>` terminal (the `string-array` tag), a serde_bytes
 * `Vec<u8>` (the `bytes` tag — ONLY the exact `Vec<u8>` type; memberTag fails
 * `Option<Vec<u8>>` with or without the annotation, so it must fail here too)
 * and a `Vec` of a slice or adapter-owned type (an adapter-owned base type
 * resolves through the registry, never through a table). Round C4gh: the
 * closed `FieldPath` alias is admitted as a plain (non-`Vec`) member, exactly
 * where `memberTag` resolves it.
 */
export function structMemberAdmissible(field: SnapshotField, slice: ReadonlySet<string>, owner?: string): boolean {
  const { vec, inner } = unwrap(field.type);
  const base = shortName(inner);
  // Round grammar: the pinned tuple-pair member is a terminal-per-element
  // `Vec` form (`u64-string`); see `memberTag`.
  if (field.type === TUPLE_PAIR_TYPE) return true;
  // Round C4k remainder (QueryResult.versions) + the exact owner-keyed optional_bin member.
  if (field.type === 'Option<Vec<u64>>') return true;
  if (field.type === 'Option<Vec<u8>>') return owner !== undefined && fieldRidesOptionalBin(field, owner);
  // Round C4hi: the exact `Vec<FieldPath>` alias-element form (the seeded
  // `GroupBy` widening; memberTag parity — see the mirror in
  // `adapter-mirror.ts`); round C4j2: the exact `Vec<Vec<String>>` form too.
  if (field.type === 'Vec<FieldPath>' || field.type === 'Vec<Vec<String>>' || field.type === 'Vec<IdPath>') return true; // round C4hi/C4j2/numeric-fkts20 (CreateIndexOp) exact alias-element forms
  // Round grammar: the exact double-option member only with its exact pinned
  // fact (memberTag parity; see the mirror in `adapter-mirror.ts`).
  if (
    field.type === DOUBLE_OPTION_TYPE &&
    (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')
  ) {
    return true;
  }
  if (!vec) {
    return (
      baseIsTerminal(base) ||
      Object.hasOwn(MEMBER_TYPE_ALIASES, base) ||
      slice.has(base) ||
      ADAPTER_OWNED_ALL.has(base) || OPAQUE_HANDWRITTEN_MEMBER_TYPES.has(base)
    );
  }
  if (base === 'u8') {
    return field.type === 'Vec<u8>' && (field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes');
  }
  return base === 'String' || slice.has(base) || ADAPTER_OWNED_ALL.has(base) || OPAQUE_HANDWRITTEN_MEMBER_TYPES.has(base);
}

export function fail(message: string): never {
  throw new Error(`wire dictionary nested tables: ${message}`);
}

/** True when `base` names a closed adapter-owned type (the EXTENDED
 * `ADAPTER_OWNED_ALL` set: C4k base + the C4l adapters + the root-enum
 * family). Exported for `generate-ids.ts`, which admits adapter-owned
 * members at the seeded root payload variants. */
export function isAdapterOwnedBase(base: string): boolean {
  return ADAPTER_OWNED_ALL.has(base);
}

/** Serde facts as emitted `[name]` / `[name, value]` pairs text. */
function serdePairsText(facts: readonly SnapshotSerdeFact[]): string {
  const parts = facts.map((fact) =>
    fact.value === undefined ? `['${fact.name}']` : `['${fact.name}', '${fact.value}']`,
  );
  return `[${parts.join(', ')}]`;
}

/** The pinned default value literal of a field, or `undefined`. */
export function defaultLiteral(field: SnapshotField): string | undefined {
  const facts = field.serde ?? [];
  const defaultFact = facts.find((fact) => fact.name === 'default');
  if (defaultFact === undefined) return undefined;
  if (defaultFact.value !== undefined) {
    const pinned = DEFAULT_FNS[defaultFact.value];
    if (pinned === undefined) {
      fail(`unpinnable default fn ${defaultFact.value} on field "${field.wire}"`);
    }
    return pinned;
  }
  const { option, vec, inner } = unwrap(field.type);
  if (option) return 'null';
  if (vec) return '[]';
  const base = shortName(inner);
  if (base === 'bool') return 'false';
  if (base === 'usize') return '0';
  if (/^[ui](8|16|32|64)$/.test(base)) return '0';
  if (base === 'String') return "''";
  const enumDefault = ENUM_DEFAULTS[base];
  if (enumDefault !== undefined) return enumDefault;
  fail(`unpinnable bare default on field "${field.wire}" of type ${field.type}`);
}

/**
 * The `(option, vec, tag)` of one member: a terminal tag, a `Vec` terminal
 * tag, or a slice type name; every `skip_serializing_if` / `with` /
 * `deserialize_with` fact must be one of the pinned byte rules.
 */
export function memberTag(field: SnapshotField, slice: ReadonlySet<string>, memberKey?: string): { option: boolean; vec: boolean; tag: string; len?: number; double?: true } {
  for (const fact of field.serde ?? []) {
    if (fact.name === 'skip_serializing_if' && (fact.value === undefined || !SKIP_VALUES.has(fact.value))) {
      fail(`unpinnable skip_serializing_if on field "${field.wire}"`);
    }
    // Round grammar: the pinned double-option rule (`deserialize_double_option`
    // on the exact `Option<Option<u64>>`) is a pinned byte rule.
    const pinnedDoubleOption =
      fact.value === 'deserialize_double_option' && field.type === DOUBLE_OPTION_TYPE;
    // round batch-l O8: the closed write-slot operand helper pairs are pinned byte rules on their exact `Type.member` keys (see `./pinned-member-facts.ts`)
    const writeSlotHelpers = PINNED_WRITE_SLOT_OPERAND_HELPERS[memberKey ?? ''];
    if (fact.name === 'deserialize_with' && fact.value !== 'deserialize_tx_isolation' && !pinnedDoubleOption && PINNED_DESERIALIZE_WITH[fact.value ?? ''] !== field.type && !(writeSlotHelpers !== undefined && writeSlotHelpers[0] === field.type && writeSlotHelpers[2] === fact.value)) { // round C4j2: the closed decode-only validators are pinned byte rules (the fts_tokenizer fact additionally carries the decode value rule of payload.ts PINNED_VALUE_VALIDATORS)
      fail(`deserialize_with on nested field "${field.wire}"`);
    }
    // Round numeric-fkts20: a `serialize_with` fact is a pinned byte rule — the closed serde_bytes bin form on the exact `Vec<u8>` (`FilterValue::Binary`), or the seeded `Type.member` write-slot pair (the encode side of `PINNED_WRITE_SLOT_OPERAND_HELPERS`); any other one fails closed.
    if (fact.name === 'serialize_with' && !(fact.value === 'serde_bytes::serialize' && field.type === 'Vec<u8>') && !(writeSlotHelpers !== undefined && writeSlotHelpers[0] === field.type && writeSlotHelpers[1] === fact.value)) fail(`serialize_with on nested field "${field.wire}"`);
    if (fact.name === 'with' &&
        !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>') &&
        // Round C4c-2 continuation: the pinned `record_id_wire` codec on the
        // `RecordId` member (db_message.rs lines 385, 404-420 — fixed 16-byte
        // bin) is a pinned byte rule too.
        !(fact.value === 'record_id_wire' && shortName(field.type) === 'RecordId') &&
        // Round C4f: the closed base58 `RecordId` member forms (`BASE58_MEMBER_FIELD_SEEDS`
        // in `./nested-seeds.ts`) are pinned byte rules too (`scalars/record_id_string.rs`).
        // The WHOLE field must be an exact single-fact rider: a duplicated or extra `with`
        // fact fails even when a valid first fact is present.
        !fieldRidesBase58Member(field) &&
        !fieldRidesOptionalBin(field, memberKey) && !fieldRidesPinnedWith(field)) {
      fail(`unsupported with on field "${field.wire}"`);
    }
  }
  let type = field.type;
  let option = false;
  const optionMatch = /^Option<(.+)>$/.exec(type);
  if (optionMatch !== null) {
    option = true;
    type = optionMatch[1]!;
  }
  // Round grammar: the pinned double-option member keeps the `option` flag
  // and adds `double: true` (three wire states, see DOUBLE_OPTION_STRUCT_SEEDS).
  if (field.type === DOUBLE_OPTION_TYPE && (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) {
    return { option: true, vec: false, tag: 'u64', double: true };
  }
  if (field.type === 'Option<Vec<u8>>' && fieldRidesOptionalBin(field, memberKey)) {
    return { option: true, vec: false, tag: 'bytes' };
  }
  const terminal = terminalTag(type);
  if (terminal !== undefined) return { option, vec: false, tag: terminal };
  // Round C4c-1: a fixed-size `[String; N]` member is the `string-array`
  // tag with the pinned length (ResourceRef Store/Table, oracle above).
  const fixed = FIXED_STRING_ARRAY.exec(type);
  if (fixed !== null) {
    return { option, vec: false, tag: 'string-array', len: Number(fixed[1]) };
  }
  // Round numeric-fkts16d: a seeded bin16 member is a fixed 16-byte
  // MessagePack BIN16 (`0xc4 0x10`), NEVER the byte-array form — exact
  // closed seed facts only (`BIN16_MEMBER_SEEDS`, ./pinned-member-facts.ts).
  if (fieldRidesBin16(field, memberKey)) return { option, vec: false, tag: 'bin16' };
  // Round C4d: a fixed-size BYTE array member is the `byte-array` tag with
  // the pinned length (the `SchemaMigrationPredecessor` checksum, oracle
  // above). The wire form is an ARRAY of N unsigned integers, never a bin.
  const fixedBytes = FIXED_BYTE_ARRAY.exec(type);
  if (fixedBytes !== null) {
    return { option, vec: false, tag: 'byte-array', len: Number(fixedBytes[1]) };
  }
  // Round C4hi: the closed `Vec<FieldPath>` widening (the ALIAS element form of the
  // `string-array` terminal: a msgpack array of string arrays), admitted ONLY as the
  // exact type text for the pair-seeded members (`VEC_FIELD_PATH_MEMBER_SEEDS`;
  if (type === 'Vec<FieldPath>' || type === 'Vec<Vec<String>>') {
    return { option, vec: true, tag: 'string-array' };
  }
  if (type === 'Vec<IdPath>') return { option, vec: true, tag: 'u64-array' }; // round numeric-fkts20: the closed `Vec<IdPath>` alias-element form (CreateIndexOp fields/include)
  // Round C4f: the closed base58 `RecordId` member form — the wire value is
  // a msgpack STRING of the canonical base58btc text (see the seed doc); the
  // named-form TS value is the base58 string itself. The `Option<RecordId>`
  // form keeps the `option` flag (None = nil, like every option member).
  if (fieldRidesBase58Member(field)) {
    return { option, vec: false, tag: 'record-id-base58' };
  }
  if (type === 'Vec<u8>') {
    // `bytes` is the serde_bytes bin form: an unannotated `Vec<u8>` is not
    // admissible.
    if (!(field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes')) {
      fail(`unannotated Vec<u8> on field "${field.wire}"`);
    }
    return { option, vec: false, tag: 'bytes' };
  }
  const vecMatch = /^Vec<(.+)>$/.exec(type);
  if (vecMatch !== null) {
    // Round grammar: the pinned tuple-pair member is the `u64-string`
    // terminal tag carried as a `Vec` (an array of 2-element arrays).
    if (field.type === TUPLE_PAIR_TYPE) {
      return { option, vec: true, tag: 'u64-string' };
    }
    // Round C4k remainder: the exact `Option<Vec<u64>>` member form (the
    // `QueryResult.versions` per-record versions, query_result.rs 181-190;
    // pinned by the `query_result_tests.rs` FULL goldens) — a plain array of
    // `u64` terminals under the pinned `Option` nil, same grammar as the
    // tuple-pair form above; the parent carries the seed gates.
    if (field.type === 'Option<Vec<u64>>') {
      return { option, vec: true, tag: 'u64' };
    }
    const base = shortName(vecMatch[1]!);
    // Round C4c-2: Option/Vec wrappers are transparent — a Vec of an
    // adapter-owned type resolves through the registry exactly like the
    // plain/Option member below, so it is admitted with `vec: true`.
    if (!slice.has(base) && !ADAPTER_OWNED_ALL.has(base) && !OPAQUE_HANDWRITTEN_MEMBER_TYPES.has(base)) {
      fail(`Vec element outside the slice on field "${field.wire}"`);
    }
    return { option, vec: true, tag: base };
  }
  // Round C4c-1: the closed alias table (see `MEMBER_TYPE_ALIASES`).
  const base = shortName(type);
  // Own keys only: a type named `constructor`/`toString` must not resolve to an
  // inherited `Object.prototype` member.
  const alias = Object.hasOwn(MEMBER_TYPE_ALIASES, base) ? MEMBER_TYPE_ALIASES[base] : undefined;
  if (alias !== undefined) return { option, vec: false, tag: alias };
  // Round C4f item 3: the EXACT recursive member of the `SelectExpr` Add/Sub/Mul/Div
  // struct variants (`select_expr_tests.rs` lines 58-113), checked on the RAW member
  // type text (`Option<Box<SelectExpr>>` falls through to the fail-closed check below);
  // never a general `Box`. The recursion is bounded by `SLICE_DEPTH_BUDGET`.
  if (field.type === 'Box<SelectExpr>') return { option: false, vec: false, tag: 'SelectExpr' };
  // Round C4c-2: an adapter-owned member resolves through the registry; the
  // emitted row carries the type name as the tag.
  if (ADAPTER_OWNED_ALL.has(base)) return { option, vec: false, tag: base };
  if (!slice.has(base) && !OPAQUE_HANDWRITTEN_MEMBER_TYPES.has(base)) fail(`member outside the slice on field "${field.wire}"`);
  return { option, vec: false, tag: base };
}

/** One emitted member row of a struct table. */
export function memberRowText(index: number, field: SnapshotField, tag: string, option: boolean, vec: boolean, len?: number, double?: true): string {
  const parts = [
    `index: ${index}`,
    `wire: '${field.wire}'`,
    `type: '${tag}'`,
  ];
  if (len !== undefined) parts.push(`len: ${len}`);
  parts.push(`option: ${option ? 'true' : 'false'}`);
  if (double === true) parts.push('double: true');
  if (vec) parts.push('vec: true');
  // A double-option member's Rust default is the OUTER `None` — the key is
  // ABSENT in the named form — so no `dv` is emitted for it.
  const dv = double === true ? undefined : defaultLiteral(field);
  if (dv !== undefined) parts.push(`dv: ${dv}`);
  parts.push(`serde: ${serdePairsText(field.serde ?? [])}`);
  return `Object.freeze({ ${parts.join(', ')} })`;
}
