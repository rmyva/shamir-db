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
  'UpdateOp.set': ['QueryValue', 'serialize_value', 'deserialize_value'],
  'SetOp.key': ['QueryValue', 'serialize_value', 'deserialize_value'],
  'SetOp.value': ['QueryValue', 'serialize_value', 'deserialize_value'],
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

