/**
 * Round C4j2 (task #2140) pinned member-fact tables, split out of
 * `./generate-nested.ts` to keep that file within its 1000-line budget. The
 * mirrors (`ids/__tests__/adapter-mirror.ts`, `ids/__tests__/ids-drift.test.ts`)
 * restate these closed lists on purpose and must agree line by line.
 */
import { EXT_ENUM_BOX_MEMBER_SEEDS, OPTIONAL_BIN_MEMBER_SEEDS } from './nested-seeds.js';
import type { SnapshotField } from './generate-nested.js';

export { PINNED_DESERIALIZE_WITH, QUALIFIED_SKIP_VALUES, VEC_VEC_STRING_MEMBER_SEEDS } from './nested-seeds.js';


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

/** Round numeric-fktsgen (task #2331): the closed `with` fact allowlist for
 * wire-neutral validation hooks on their exact raw member type
 * (`Pagination::After.key` carries `Vec<DVal>` with `pagination_key`,
 * limit.rs 171-210). */
export const PINNED_WITH_FACTS: Readonly<Record<string, string>> = {
  pagination_key: 'Vec<DVal>',
};

/** Round numeric-fktsgen (task #2331): the closed hand-written custom numeric codec seeds joining `SLICE_ADAPTERS` (bespoke byte rules, never table grammar). */
export const CUSTOM_ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set(['DVal', 'WireFault']);
export const CUSTOM_ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = { DVal: 'dval', WireFault: 'wire-fault' };
/** Round numeric-fktsgen (task #2331): refreshed-snapshot `impl` overrides of the C4l/C4m adapter seeds (Rust promoted them to hand_written numeric codecs). */
export const ADAPTER_IMPL_OVERRIDES: Readonly<Record<string, string>> = { BatchResponse: 'hand_written', BatchRequest: 'hand_written', SubBatchOp: 'hand_written' };
/** Round numeric-fktsgen (task #2331): closed opaque hand-written member types whose field wire is owned by the root codec override (`QueryResult.value` raw QueryResultValue, root/nested.ts), not a generated table or adapter. */
export const OPAQUE_HANDWRITTEN_MEMBER_TYPES: ReadonlySet<string> = new Set(['QueryResultValue']);
