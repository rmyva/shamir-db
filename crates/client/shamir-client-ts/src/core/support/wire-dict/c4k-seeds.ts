/**
 * Round C4k (task #2030, prompt 277) seed additions, kept in their OWN seed
 * file so `nested-seeds.ts` stays within its 1000-line budget. The sets
 * below AUGMENT the closed lists of `nested-seeds.ts` exactly by the round
 * C4k entries; every generator consumer that must see the round additions
 * imports THESE names (the generator's other seeds still come from
 * `nested-seeds.ts`). The mirrors in `__tests__/adapter-mirror.ts` and
 * `__tests__/c4k-mirror.test.ts` stay independently pinned.
 */
import { ADAPTER_MODULE_NAMES, ADAPTER_ORACLE_SEEDS } from './ids/nested-seeds.js';

/** The C4k adapter seeds (only difference vs. `ADAPTER_ORACLE_SEEDS`):
 * `FieldRuleDto`, the flat 21-field mode-aware serde pair — exact numeric
 * goldens `SIMPLE_NUMERIC`/`KEYSET_MIN_NUMERIC`/`MINIMAL_NUMERIC`/
 * `FULL_NUMERIC` (`converted/ddl_side/field_rule_tests.rs` lines 94-199,
 * asserted 290-446) — and `QueryRecord`, the passthrough record terminal
 * whose exact golden literals are
 * `converted/read_side/core/query_record_tests.rs` (six round-trip Direct
 * slots plus the encode-only Bin slot and the IdBytes routing). The `record`
 * ROOT variant is ADMITTED in the C4k remainder (oracle f1ec38025 pins its
 * exact root literals in `converted/roots_side/cursor_roots_tests.rs`:
 * NUMERIC `81 1b 81 00 07` / NAMED 21 B), seeded in
 * `ROOT_ADAPTER_PAYLOAD_SEEDS` (nested-seeds.ts) together with the
 * struct-root closure `create_cursor`/`cursor_page` (their payloads are
 * slice STRUCTS and close without a root seed). */
export const C4K_ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  ...ADAPTER_ORACLE_SEEDS,
  'FieldRuleDto',
  'QueryRecord',
]);

/** The C4k module-name mapping (only difference vs. `ADAPTER_MODULE_NAMES`):
 * kebab-case of the Rust type name; the round subfolder `impl/c4k/`. */
export const C4K_ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = {
  ...ADAPTER_MODULE_NAMES,
  FieldRuleDto: 'field-rule-dto',
  QueryRecord: 'query-record',
};

/** Round C4k BLOCKED list: EMPTY since the owner budget decision was MADE —
 * `Select` (the only former entry, exact bytes `read_query_tests.rs`
 * NUMERIC bytes 10-15 `82 00 91 00 01 c2`) is now seeded in
 * `STRUCT_ORACLE_SEEDS` and admitted; the derived `SLICE_DEPTH_BUDGET`
 * moves 4 -> 5 and the boundary tests pin accept-at-limit /
 * reject-one-past. Round C4k remainder: `ReadQuery`, `QueryResult`,
 * `AddSchemaRuleOp`, `CreateTableOp` and `SetTableSchemaOp` join the same
 * closed gates (oracle f1ec38025 pins every one of their full reached
 * shapes: read_query_tests.rs 21-432, query_result_tests.rs 44-279,
 * ddl_ops_side/{add_schema_rule,create_table,set_table_schema}_op_tests.rs)
 * and the derived `SLICE_DEPTH_BUDGET` moves 5 -> 6 (the graph-derived
 * longest path is now ReadQuery -> Select -> SelectItem -> SelectExpr ->
 * SelectExprValue). The set stays as the round's closed blocked-type gate. */
export const C4K_BLOCKED_TYPES: ReadonlySet<string> = new Set([]);

// ── Round 373 (`InsertOp.on_conflict` wire closure, brief
// `373-wire-on-conflict-closure.md`) ────────────────────────────────────────
/** The closed round-373 snapshot additions the generators must see and the
 * independent mirrors must pin. BOTH types join the nested slice through the
 * generators' OWN plain rules with NO widened fact — `ConflictAction` is the
 * all-unit plain derived enum of the round (`SLICE_ENUMS`, bare declaration
 * index, `indexed_keys.rs` `serialize_unit_variant`; oracle
 * `converted/roots_side/insert_conflict_tests.rs`) and `InsertConflict` is a
 * derived plain struct whose members are the `string-array` terminal and
 * that slice enum — so no selection gate widens and no seed list grows
 * beyond this inventory; it is the closed round fact the mirrors assert
 * against the generated tables and the shared JSON vectors (accept
 * `insertop-onconflict-select` covers `ConflictAction::Select`, the only
 * declared variant, through the `InsertOp.on_conflict` key-4 slot). */
export const C4L_SNAPSHOT_ADDITIONS: ReadonlySet<string> = new Set([
  'InsertConflict',
  'ConflictAction',
]);
