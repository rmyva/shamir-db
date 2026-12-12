/**
 * Round C4j2 (task #2140) pinned member-fact tables, split out of
 * `./generate-nested.ts` to keep that file within its 1000-line budget. The
 * mirrors (`ids/__tests__/adapter-mirror.ts`, `ids/__tests__/ids-drift.test.ts`)
 * restate these closed lists on purpose and must agree line by line.
 */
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
