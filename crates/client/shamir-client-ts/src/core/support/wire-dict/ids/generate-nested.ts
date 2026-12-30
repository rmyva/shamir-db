/**
 * Pure generator for the nested slice tables of the wire dictionary (round
 * C3; C4a adds the externally tagged enum family; C4c-1 the NEWTYPE variant,
 * `usize`/`f64` terminals, fixed string arrays, the `FieldPath` alias and the
 * pinned `BatchLimits` default fns; C4c-2 the adapter-owned family
 * `SLICE_ADAPTERS`; C4gh the plain-Serde `plain` flag and the compact
 * emission form; C4j2 the closed decode-only validators; C4k remainder the
 * exact `Option<Vec<u64>>` versions form of `QueryResult`).
 *
 * `generateNestedTables(snapshot)` recomputes the SELECTION RULE over the
 * parsed snapshot (read through `clientSnapshot` of
 * `./pinned-member-facts.ts`) and returns the exact text of `nested.gen.ts`:
 * - `SLICE_ENUMS`: every plain unit enum of the slice whose variant ids are
 *   NOT explicit (bare declaration index on the wire, `indexed_keys.rs`
 *   `serialize_unit_variant`); an all-unit enum whose snapshot variants carry
 *   EXPLICIT sparse numeric ids (`SPARSE_ENUM_IDS`) joins the
 *   `SLICE_SPARSE_ENUMS` wire→id pair table instead and FAILS CLOSED if
 *   unseeded;
 * - `SLICE_EXT_ENUMS`: every externally tagged derived enum of the slice —
 *   unit and NEWTYPE and struct variants only, `deny_unknown_fields` flag,
 *   ordered variant table with per-variant member tables (unit variant = the
 *   bare id, payload variant = the one-entry map `{id: payload}`,
 *   `shamir-wire-derive/src/lib.rs` 117-147, pinned by
 *   `converted/read_side/visibility_tests.rs` and
 *   `converted/read_side/untagged/aggregate_field_tests.rs`);
 * - `SLICE_NEWTYPES`: every transparent newtype over a terminal;
 * - `SLICE_STRUCTS`: every derived plain struct of the slice (`deny` flag,
 *   ordered member rows with the same member facts as C3);
 * - `SLICE_ADAPTERS`: the closed ADAPTER-OWNED family (adapter module name +
 *   snapshot member count; DATA ONLY, the registry lives in
 *   `wire-dict/adapters/registry.ts`).
 *
 * SELECTION RULE (fixed point over `types`): verdict `indexed` AND (a plain
 * unit enum | a transparent newtype over a terminal | a DERIVED plain struct
 * with at least one field, no `flatten`, no `deserialize_with`, no `with`
 * other than `serde_bytes` on `Vec<u8>`, whose every member's unwrapped base
 * type is terminal or in the slice) | an EXTERNALLY TAGGED derived enum
 * whose variants are all unit/NEWTYPE/struct and whose numeric bytes a
 * converted oracle pins — external knowledge, so the admissible enums are
 * SEEDED in `EXT_ENUM_ORACLE_SEEDS` (closed). Structs whose eligibility rides
 * a WIDENED fact (C4c-1/C4gh/C4f/C4j2 additions, the double-option, the
 * tuple-pair, the base58 `RecordId` forms, the `Vec<FieldPath>`/
 * `Vec<Vec<String>>`/exact `Option<Vec<u64>>` member forms) join ONLY behind
 * their closed gates (`STRUCT_ORACLE_SEEDS`, `DOUBLE_OPTION_STRUCT_SEEDS`,
 * `TUPLE_PAIR_STRUCT_SEEDS`, `BASE58_MEMBER_STRUCT_SEEDS` + the exact field
 * map, `VEC_FIELD_PATH_MEMBER_SEEDS`, `VEC_VEC_STRING_MEMBER_SEEDS`).
 * Adapter-owned members ride the closed `ADAPTER_MEMBER_STRUCT_SEEDS` gate
 * (C4c-2); root payload variants behind `ROOT_ADAPTER_PAYLOAD_SEEDS`
 * (`generate-ids.ts`). A widened-eligibility struct without a pinning oracle
 * fails closed and stays out. Hand-written `indexed` types stay out of the
 * derived tables; the oracle-pinned ones join the adapter family instead
 * (round fkts5: the STRICT NUMERIC oracle seeds — `InsertOp` `hand_written`
 * with the tombstone member and `SubscriptionSource` `custom numeric codec`
 * with the fixed `numeric_id` map — join the STRUCT tables behind
 * `STRUCT_ORACLE_SEEDS`). `Option`/`Vec` wrappers are transparent for
 * membership. The function FAILS CLOSED: an unpinned `skip_serializing_if` (only
 * `Option::is_none`, `is_false`, `Vec::is_empty`, `FkAction::is_no_action`
 * and the `QUALIFIED_SKIP_VALUES` aliases are pinned), an unpinned default
 * (see `DEFAULT_FNS`/`ENUM_DEFAULTS`) or a member outside the slice aborts
 * the generation instead of guessing a byte rule; a member type the snapshot
 * does not define is equally fail-closed EXCEPT for the single closed
 * `MEMBER_TYPE_ALIASES` entry (`FieldPath = Vec<String>`,
 * `read/core/field_path.rs:2`, pinned by the `AggregateField` goldens).
 *
 * The function is pure and never mutates its input; the drift test
 * `ids/__tests__/ids-drift.test.ts` regenerates this text and asserts
 * equality with the committed `nested.gen.ts`.
 */

import {
  ADAPTER_MEMBER_STRUCT_SEEDS,
  BASE58_MEMBER_STRUCT_SEEDS,
  C4GH_COMPACT_NAMES,
  DOUBLE_OPTION_STRUCT_SEEDS,
  EXT_ENUM_BOX_MEMBER_SEEDS,
  EXT_ENUM_ORACLE_SEEDS,
  EXT_ENUM_VARIANT_FORM_SEEDS,
  PLAIN_SERDE_EXT_ENUMS,
  ROOT_ENUM_PAYLOAD_SEEDS,
  ROOT_ADAPTER_PAYLOAD_SEEDS,
  SPARSE_ENUM_IDS,
  STRUCT_ORACLE_SEEDS,
  TUPLE_PAIR_STRUCT_SEEDS,
  VEC_FIELD_PATH_MEMBER_SEEDS,
  VEC_VEC_STRING_MEMBER_SEEDS,
} from './nested-seeds.js';
import { C4K_ADAPTER_MODULE_NAMES, C4K_ADAPTER_ORACLE_SEEDS } from '../c4k-seeds.js';
import { C4L_SLICE_ADDITIONS, C4L_ADAPTER_MODULE_NAMES, C4L_ADAPTER_ORACLE_SEEDS, C4L_ROOT_ENUM_ADAPTER_NAMES, C4M_ADAPTER_ORACLE_SEEDS, C4M_ADAPTER_IMPL, C4M_ADAPTER_MODULE_NAMES } from '../c4l-seeds.js'; // round C4m: the batch request graph adapter family (seeds + impl requirements + module names live beside the C4l ones)
import {
  ADAPTER_IMPL_OVERRIDES,
  CUSTOM_ADAPTER_MODULE_NAMES,
  CUSTOM_ADAPTER_ORACLE_SEEDS,
  DOUBLE_OPTION_TYPE,
  HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS,
  HAND_WRITTEN_EXT_ENUM_SEEDS,
  NUMERIC_CODEC_STRUCT_ORACLE_SEEDS,
  PINNED_DESERIALIZE_WITH,
  PINNED_WRITE_SLOT_OPERAND_HELPERS,
  PLAIN_HAND_WRITTEN_STRUCT_SEEDS,
  TUPLE_PAIR_TYPE,
  base58FieldSeedsMatch,
  boxEnumSeedsComplete,
  fail,
  fieldRidesBase58Member,
  fieldRidesOptionalBin,
  fieldRidesPinnedWith,
  memberRowText,
  memberTag,
  structMemberAdmissible,
  structNeedsOracleSeed,
  structRidesAdapterMembership,
  structRidesBase58Member,
  structRidesDoubleOption,
  structRidesTuplePair,
  terminalTag,
} from './pinned-member-facts.js';
import type { Snapshot, SnapshotType } from './pinned-member-facts.js';
export { ROOT_ADAPTER_PAYLOAD_SEEDS }; // round C4j2: the closure-gate additions set lives in ./pinned-member-facts.js (C4J2_SLICE_ADDITIONS)
export { ROOT_ENUM_PAYLOAD_SEEDS };
export { defaultLiteral, isAdapterOwnedBase, memberTag } from './pinned-member-facts.js';
export type { Snapshot, SnapshotField, SnapshotSerdeFact, SnapshotType, SnapshotTypes } from './pinned-member-facts.js';

/**
 * The fixed-point slice selection over `snapshot.types` (see the module
 * doc). `SecretString` is seeded from its hand-written transparent oracle;
 * struct entries must be `impl: derived`, which keeps the hand-written
 * `ByteBuf` out of the slice.
 */
export function selectSliceTypes(snapshot: Snapshot): ReadonlySet<string> {
  const types = snapshot.types;
  const slice = new Set<string>(['SecretString']);
  let changed = true;
  while (changed) {
    changed = false;
    for (const name of Object.keys(types)) {
      if (slice.has(name)) continue;
      const entry = types[name]!;
      if (name === 'ReplResponse') {
        if (extEnumAdmissible(name, entry, slice)) {
          slice.add(name);
          changed = true;
        }
        continue;
      }
      if (C4L_ADAPTER_ORACLE_SEEDS.has(name)) continue;
      // Round C4m: the batch request graph adapter seeds stay out of the
      // slice exactly like the C4l adapter family (their members resolve
      // through the runtime registry via `ADAPTER_OWNED_ALL`, ./pinned-member-facts.ts).
      if (C4M_ADAPTER_ORACLE_SEEDS.has(name)) continue;
      // Round C4a: an externally tagged enum whose enum-level metadata is only the
      // NAMED-form `tag` may be verdict `named`; its NUMERIC bytes come from the WireCodec
      // derive, so an oracle-seeded enum candidate bypasses the `indexed` gate.
      const extCandidate = entry.kind === 'enum' &&
        (entry.impl === 'derived' || HAND_WRITTEN_EXT_ENUM_SEEDS.has(name)) && EXT_ENUM_ORACLE_SEEDS.has(name);
      if (entry.verdict !== 'indexed' && !extCandidate) continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        // Round C4f audit fix: the all-unit branch is gated by the closed
        // `EXT_ENUM_BOX_MEMBER_SEEDS` completeness FIRST, so a seeded ext enum whose pinned
        // variants are missing, duplicated or unit-shaped never becomes an all-unit entry.
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit') &&
            boxEnumSeedsComplete(name, variants)) {
          slice.add(name);
          changed = true;
        } else if (extCandidate && extEnumAdmissible(name, entry, slice)) {
          slice.add(name);
          changed = true;
        }
        continue;
      }
      if (entry.kind === 'newtype') {
        const fields = entry.fields ?? [];
        // Only TRANSPARENT newtypes over a terminal are eligible (the top-level
        // `serde` facts must carry the `transparent` attribute).
        if (!(entry.serde ?? []).some((fact) => fact.name === 'transparent')) continue;
        if (fields.length === 1 && terminalTag(fields[0]!.type) !== undefined) {
          slice.add(name);
          changed = true;
        }
        continue;
      }
      if (entry.kind === 'struct') {
        // Round fkts5: the STRICT NUMERIC oracle seeds are NOT derived —
        // `InsertOp` is `hand_written` (`strict_numeric_keys`, tombstone
        // member 1) and `SubscriptionSource` is the `custom numeric codec`
        // with the fixed NONCONTIGUOUS `numeric_id` map 0/4/2 (§16).
        const handWrittenPlain = entry.impl === 'hand_written' && PLAIN_HAND_WRITTEN_STRUCT_SEEDS.has(name) &&
          !(entry.serde ?? []).some((fact) => fact.name === 'strict_numeric_keys') && !HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS.has(name);
        if (entry.impl !== 'derived' && !handWrittenPlain) {
          const fields = entry.fields ?? [];
          const seedOk =
            (STRUCT_ORACLE_SEEDS.has(name) || NUMERIC_CODEC_STRUCT_ORACLE_SEEDS.has(name)) && fields.length > 0 &&
            fields.every((field) =>
              (field.serde ?? []).some((fact) => fact.name === 'tombstone') ||
              structMemberAdmissible(field, slice, `${name}.${field.wire}`));
          const strictNumeric = entry.impl === 'hand_written' && seedOk &&
            (entry.serde ?? []).some((fact) => fact.name === 'strict_numeric_keys');
          const denyUnknownNumeric = entry.impl === 'hand_written' && seedOk && HAND_WRITTEN_DENY_UNKNOWN_STRUCT_ORACLE_SEEDS.has(name) && (entry.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields'); // round numeric-fkts20: the deny_unknown_fields (no strict_numeric_keys) hand_written ops ride the closed seed set instead
          const customNumeric = entry.impl === 'custom numeric codec' && seedOk &&
            fields.every((field) => typeof field.numeric_id === 'number');
          if (strictNumeric || customNumeric || denyUnknownNumeric) {
            slice.add(name);
            changed = true;
          }
          continue;
        }
        const fields = entry.fields ?? [];
        if (fields.length === 0) continue;
        let ok = true;
        for (const field of fields) {
          for (const fact of field.serde ?? []) {
            if (fact.name === 'deserialize_with') {
              const pinnedDoubleOption =
                fact.value === 'deserialize_double_option' && field.type === DOUBLE_OPTION_TYPE;
              // round batch-l O8: the closed write-slot operand helper pairs (see `PINNED_WRITE_SLOT_OPERAND_HELPERS` in `./pinned-member-facts.ts`) are pinned byte rules on their exact `Type.member` keys (operand.rs 23 + the literal fall-through: literal bytes = the plain member form)
              const writeSlotHelpers = PINNED_WRITE_SLOT_OPERAND_HELPERS[`${name}.${field.wire}`];
              if (fact.name === 'deserialize_with' && fact.value !== 'deserialize_tx_isolation' && !pinnedDoubleOption && PINNED_DESERIALIZE_WITH[fact.value ?? ''] !== field.type && !(writeSlotHelpers !== undefined && writeSlotHelpers[0] === field.type && writeSlotHelpers[2] === fact.value)) ok = false; // round C4j2: the closed decode-only validators are pinned byte rules (the fts_tokenizer fact additionally carries the decode value rule of payload.ts PINNED_VALUE_VALIDATORS)
            }
            // Round C4f/C4gh: the closed base58 `RecordId` and exact `optional_bin` member forms are pinned byte rules too.
            if (fact.name === 'with' && !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>') && !fieldRidesBase58Member(field) && !fieldRidesOptionalBin(field, `${name}.${field.wire}`) && !fieldRidesPinnedWith(field)) ok = false;
          }
          // `Vec<u8>` is terminal `bytes` ONLY under `with: serde_bytes`; an
          // unannotated `Vec<u8>` is not admissible.
          if (field.type === 'Vec<u8>' && !(field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes')) {
            ok = false;
          }
          if (!ok) break;
          // Round C4c-2: an adapter-owned base type is membership-admissible
          // (it resolves through the registry, never through a table); round
          // C4gh: so is the closed `FieldPath` alias.
          if (structMemberAdmissible(field, slice, `${name}.${field.wire}`)) continue;
          ok = false;
        }
        if (ok && structRidesDoubleOption(fields) && !DOUBLE_OPTION_STRUCT_SEEDS.has(name)) {
          continue;
        }
        // Round grammar: the tuple-pair member closure is seeded.
        if (ok && structRidesTuplePair(fields) && !TUPLE_PAIR_STRUCT_SEEDS.has(name)) {
          continue;
        }
        // Round replication: the exact `optional_bin` member closure is seeded; unseeded riders fail closed.
        if (ok && fields.some((field) => fieldRidesOptionalBin(field, `${name}.${field.wire}`)) && !STRUCT_ORACLE_SEEDS.has(name)) continue;
        // Round C4f base58 gate (audit fix): a parent seeded in `BASE58_MEMBER_STRUCT_SEEDS`
        // ALWAYS invokes its exact map check, even with ZERO recognized base58 riders, so a
        // deleted or retyped seeded member fails closed instead of riding `STRUCT_ORACLE_SEEDS`.
        if (ok && (BASE58_MEMBER_STRUCT_SEEDS.has(name)
          ? !base58FieldSeedsMatch(name, fields)
          : structRidesBase58Member(fields))) {
          continue;
        }
        // Round C4c-1 oracle gate: a struct whose closure rides a widened
        // terminal or one of the round's own slice additions must be pinned
        // by a converted exact-byte oracle (`STRUCT_ORACLE_SEEDS`); an
        // unpinned one fails closed and stays out.
        if (ok && structNeedsOracleSeed(fields, slice) && !STRUCT_ORACLE_SEEDS.has(name)) {
          continue;
        }
        // Round C4c-2 adapter gate: an adapter-riding struct without its own
        // converted exact-byte oracle fails closed and stays out.
        if (ok && structRidesAdapterMembership(fields) && !ADAPTER_MEMBER_STRUCT_SEEDS.has(name)) {
          continue;
        }
        // Round C4hi MEMBER-LEVEL pair gate: a struct riding the exact `Vec<FieldPath>`
        // widening joins ONLY when every such member's `${typeName}.${field.wire}` pair is
        // seeded (`VEC_FIELD_PATH_MEMBER_SEEDS`, `GroupBy.fields`); renaming the wire evicts it.
        if (
          ok &&
          fields.some((field) => field.type === 'Vec<FieldPath>' || field.type === 'Vec<Vec<String>>') &&
          !fields.every(
            (field) =>
              (field.type !== 'Vec<FieldPath>' && field.type !== 'Vec<Vec<String>>') ||
              (field.type === 'Vec<FieldPath>' ? VEC_FIELD_PATH_MEMBER_SEEDS : VEC_VEC_STRING_MEMBER_SEEDS)
                .has(`${name}.${field.wire}`),
          )
        ) {
          continue;
        }
        if (ok) {
          slice.add(name);
          changed = true;
        }
      }
    }
  }
  return slice;
}

/**
 * Structural admissibility of an externally tagged enum candidate: derived
 * (checked by the caller), variants all `unit`, NEWTYPE or `struct`, and no
 * `flatten` representation at the enum level. Enum-level `tag`/`content`/
 * `untagged` metadata describes the NAMED form and does NOT exclude: only the `flatten`
 * representation changes the byte grammar at the enum level (the member-level
 * `with`/`deserialize_with` byte-changing rules are enforced by `memberTag`
 * below, and the derived requirement is checked by the caller — a
 * hand-written numeric serde stays out). A `flatten` on a struct-variant
 * MEMBER is equally excluded: it changes the member's wire grammar too. A
 * NEWTYPE variant must carry EXACTLY one member, classified by the same
 * `memberTag` (round C4c-1).
 */
function extEnumAdmissible(name: string, entry: SnapshotType, slice: ReadonlySet<string>): boolean {
  for (const fact of entry.serde ?? []) {
    // Only `flatten` changes the enum-level representation; `tag`/`content`/
    // `untagged` metadata describes the NAMED form and does not exclude.
    if (fact.name === 'flatten') {
      return false;
    }
  }
  const variants = entry.variants ?? [];
  if (variants.length === 0) return false;
  // Round C4f item 3 audit hardening (enum completeness): every `EXT_ENUM_BOX_MEMBER_SEEDS`
  // key of THIS enum must have exactly one struct-shape variant; a missing, duplicated
  // or mutated seeded arithmetic variant fails closed.
  if (!boxEnumSeedsComplete(name, variants)) return false;
  return variants.every((variant) => {
    if (variant.shape === 'unit') return true;
    if (variant.shape !== 'struct' && variant.shape !== 'newtype') return false;
    const fields = variant.fields ?? [];
    if (fields.length === 0) return false;
    try {
      // Zero-trust completeness: a seeded variant carries the EXACT complete member
      // set (one field per pinned wire, exact raw type, no other members); a deleted,
      // duplicated, renamed or extra member fails closed.
      const seedKey = `${name}::${variant.wire}`;
      const boxSeeds = EXT_ENUM_BOX_MEMBER_SEEDS[seedKey];
      if (boxSeeds !== undefined) {
        const seedWires = Object.keys(boxSeeds);
        if (fields.length !== seedWires.length) return false;
        for (const wire of seedWires) {
          const matches = fields.filter((field) => field.wire === wire);
          if (matches.length !== 1 || matches[0]!.type !== boxSeeds[wire]) return false;
        }
      }
      for (const field of fields) {
        for (const fact of field.serde ?? []) {
          if (fact.name === 'flatten') return false;
        }
        memberTag(field, slice);
        // Round grammar fail-closed enum gate: a variant member riding a widened member
        // form (double-option, tuple-pair, round C4f base58 `RecordId`, or the recursive
        // `Box<SelectExpr>`) joins ONLY through the closed enum+variant seed set
        // (`EXT_ENUM_VARIANT_FORM_SEEDS`; the Box member: the EXACT `EXT_ENUM_BOX_MEMBER_SEEDS`
        // map, the pinned wire and raw type only; any other `Box<...>` fails closed).
        const ridesDoubleOption =
          field.type === DOUBLE_OPTION_TYPE &&
          (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option');
        if (field.type === 'Box<SelectExpr>') {
          if (boxSeeds === undefined || boxSeeds[field.wire] !== field.type) return false;
        } else if (boxSeeds !== undefined) {
          return false;
        } else if ((ridesDoubleOption || field.type === TUPLE_PAIR_TYPE || fieldRidesBase58Member(field))
          && !EXT_ENUM_VARIANT_FORM_SEEDS.has(seedKey)) {
          return false;
        }
        // Round C4hi fail-closed enum gate: a variant member riding the exact
        // `Vec<FieldPath>` widening joins ONLY through its own owner/member pair seed
        // `${enumName}::${variant.wire}.${field.wire}` in `VEC_FIELD_PATH_MEMBER_SEEDS`
        // (none exists today, so every such member is rejected; fail closed).
        if (
          field.type === 'Vec<FieldPath>' &&
          !VEC_FIELD_PATH_MEMBER_SEEDS.has(`${name}::${variant.wire}.${field.wire}`)
        ) {
          return false;
        }
      }
      return true;
    } catch {
      return false;
    }
  });
}

/** Header of the generated module (must match the committed file). */
const MODULE_HEADER = `/**
 * GENERATED FILE - do not edit by hand.
 *
 * The nested slice tables of the wire dictionary (rounds C3, C4a, C4c-1,
 * C4c-2 and C4gh): for every type the selection rule selects (plain unit
 * enums, externally tagged enums with unit, NEWTYPE and struct variants,
 * transparent newtypes over a terminal, derived plain structs whose members
 * are terminal, adapter-owned, \`Option\`/\`Vec\` of those or another slice type),
 * the ordered
 * unit-variant table (\`SLICE_ENUMS\`, declaration order), the explicit sparse
 * id pair table of the seeded sparse enums (\`SLICE_SPARSE_ENUMS\`, id order),
 * the ordered
 * variant table of the externally tagged enums (\`SLICE_EXT_ENUMS\`, with the
 * \`deny_unknown_fields\` flag, per-variant \`newtype\` flags and
 * per-struct/newtype-variant member tables), the inner terminal tag of a
 * transparent newtype (\`SLICE_NEWTYPES\`), the member table of a plain
 * struct in declaration order (\`SLICE_STRUCTS\`, with the
 * \`deny_unknown_fields\` flag) and the closed family of the adapter-owned
 * types with their adapter module names and snapshot member counts
 * (\`SLICE_ADAPTERS\`; data only — the runtime registry lives in
 * \`wire-dict/adapters/registry.ts\`). Round C4gh additionally marks the
 * externally tagged enums of the PLAIN-Serde family with the \`plain\`
 * metadata flag (an unknown UNSIGNED variant identifier classifies as
 * \`decode\` there, not \`invalid-identifier\`). Regenerated by the pure function
 * \`generateNestedTables\` in \`./generate-nested.ts\` from the snapshot
 * \`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json\`; the
 * drift test \`ids/__tests__/ids-drift.test.ts\` regenerates this text and
 * asserts equality with the committed file.
 */
`;

/**
 * Validate the parsed snapshot and return the exact text of the generated
 * nested slice module `nested.gen.ts` (LF endings, two-space indent, single
 * quotes, trailing newline).
 */
export function generateNestedTables(snapshot: unknown): string {
  if (typeof snapshot !== 'object' || snapshot === null) {
    fail('snapshot must be an object');
  }
  const slice = selectSliceTypes(snapshot as Snapshot);
  const types = (snapshot as Snapshot).types;
  const out: string[] = [MODULE_HEADER, '\n'];
  out.push('export const SLICE_ENUMS = Object.freeze({\n');
  const sparseRows: string[] = [];
  for (const name of Object.keys(types)) {
    // ALL-UNIT enums only: a mixed unit/struct enum belongs in `SLICE_EXT_ENUMS`
    // below (emitting it here would route it to the numeric unit-variant codec in
    // `root/nested.ts`, which checks `ENUMS` before `EXT_ENUMS`).
    if (!slice.has(name) || types[name]!.kind !== 'enum') continue;
    const variants = types[name]!.variants ?? [];
    if (!(variants.length > 0 && variants.every((variant) => variant.shape === 'unit'))) continue;
    // Round fk-fault (blocking finding 2): an enum with EXPLICIT variant ids
    // must never be emitted by declaration order. Contiguous explicit ids
    // 0..n-1 stay in the dense table; NON-CONTIGUOUS ones join the sparse
    // pair table — but ONLY behind the closed `SPARSE_ENUM_IDS` seed (fail
    // closed on holes otherwise), and the ids themselves must be unique and
    // strictly increasing.
    if (variants.some((variant) => typeof variant.id === 'number')) {
      // Fail closed on a PARTIAL explicit-id list: it is never emitted by
      // declaration order.
      const explicitIds: number[] = variants.map((variant) => {
        const id = variant.id;
        if (typeof id !== 'number') fail(`enum "${name}" carries explicit ids on only some of its variants`);
        return id;
      });
      const contiguous = explicitIds.every((id, index) => id === index);
      if (!contiguous) {
        if (!SPARSE_ENUM_IDS.has(name)) fail(`sparse explicit variant ids on unseeded enum "${name}"`);
        for (let i = 1; i < explicitIds.length; i += 1) {
          const id = explicitIds[i]!;
          const previous = explicitIds[i - 1]!;
          if (id <= previous) fail(`sparse enum "${name}" ids not unique and strictly increasing at ${id}`);
        }
        const pairs = variants.map((variant, index) => `    ['${variant.wire}', ${explicitIds[index]!}],\n`);
        sparseRows.push(`  '${name}': Object.freeze([\n${pairs.join('')}  ]),\n`);
        continue;
      }
    }
    const wires = variants.map((variant) => `'${variant.wire}'`).join(', ');
    out.push(`  '${name}': Object.freeze([${wires}]),\n`);
  }
  out.push('});\n\n');
  out.push('export const SLICE_SPARSE_ENUMS = Object.freeze({\n');
  out.push(...sparseRows);
  out.push('});\n\n');
  out.push('export const SLICE_EXT_ENUMS = Object.freeze({\n');
  for (const name of Object.keys(types)) {
    // The externally tagged table is exactly the MIXED-shape enum selection:
    // every slice enum that is not all-unit (the all-unit enums were already
    // emitted into `SLICE_ENUMS` above, so no enum is classified twice).
    if (!slice.has(name) || types[name]!.kind !== 'enum') continue;
    const entry = types[name]!;
    const variants = entry.variants ?? [];
    if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit')) continue;
    const deny = (entry.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
    out.push(`  '${name}': Object.freeze({\n`);
    out.push(`    deny: ${deny ? 'true' : 'false'},\n`);
    // Round C4gh: plain-Serde enums carry the `plain` flag — an unknown
    // UNSIGNED variant identifier is `decode` there, not `invalid-identifier`.
    if (PLAIN_SERDE_EXT_ENUMS.has(name)) out.push('    plain: true,\n');
    out.push('    variants: Object.freeze([\n');
    variants.forEach((variant, index) => {
      if (variant.shape === 'unit') {
        out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: true, fields: Object.freeze([]) }),\n`);
        return;
      }
      // Round C4c-1: a NEWTYPE variant is one entry in the one-entry-map
      // form `{id: payload}` whose payload is the single inner value; the
      // row carries `newtype: true` and EXACTLY one member.
      if (variant.shape === 'newtype') {
        const inner = variant.fields ?? [];
        if (inner.length !== 1) fail(`newtype variant "${variant.wire}" of ${name} must carry exactly one member`);
        const field = inner[0]!;
        const { option, vec, tag, len, double } = memberTag(field, slice);
        const row = memberRowText(0, field, tag, option, vec, len, double);
        if (C4GH_COMPACT_NAMES.has(name)) {
          out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: false, newtype: true, fields: Object.freeze([${row}]) }),\n`);
        } else {
          out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: false, newtype: true, fields: Object.freeze([\n`);
          out.push(`        ${row},\n`);
          out.push('      ]) }),\n');
        }
        return;
      }
      const rows = (variant.fields ?? []).map((field, fieldIndex) => {
        const { option, vec, tag, len, double } = memberTag(field, slice);
        return memberRowText(fieldIndex, field, tag, option, vec, len, double);
      });
      if (C4GH_COMPACT_NAMES.has(name)) {
        out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: false, fields: Object.freeze([${rows.join(', ')}]) }),\n`);
        return;
      }
      out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: false, fields: Object.freeze([\n`);
      rows.forEach((row) => {
        out.push(`        ${row},\n`);
      });
      out.push('      ]) }),\n');
    });
    out.push('    ]),\n');
    out.push('  }),\n');
  }
  out.push('});\n\n');
  out.push('export const SLICE_NEWTYPES = Object.freeze({\n');
  for (const name of Object.keys(types)) {
    if (!slice.has(name) || types[name]!.kind !== 'newtype') continue;
    const inner = (types[name]!.fields ?? [])[0]!.type;
    const tag = terminalTag(inner);
    if (tag === undefined) fail(`newtype ${name} inner type is not terminal`);
    out.push(`  '${name}': '${tag}',\n`);
  }
  out.push('});\n\n');
  out.push('export const SLICE_STRUCTS = Object.freeze({\n');
  for (const name of Object.keys(types)) {
    if (!slice.has(name) || types[name]!.kind !== 'struct') continue;
    const entry = types[name]!;
    const deny = (entry.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
    // Round fkts5: the row index is the WIRE member id (the fixed
    // `numeric_id`, else the declaration index); a `tombstone` member is
    // NOT emitted as a row (`deny_unknown_fields` refuses its id).
    const structRows = (entry.fields ?? [])
      .map((field, index) => ({ field, index }))
      .filter(({ field }) => !(field.serde ?? []).some((fact) => fact.name === 'tombstone'))
      .map(({ field, index }) => {
        const { option, vec, tag, len, double } = memberTag(field, slice, `${name}.${field.wire}`);
        return memberRowText(field.numeric_id ?? index, field, tag, option, vec, len, double);
      });
    if (C4GH_COMPACT_NAMES.has(name)) {
      out.push(`  '${name}': Object.freeze({ deny: ${deny ? 'true' : 'false'}, fields: Object.freeze([${structRows.join(', ')}]) }),\n`);
      continue;
    }
    out.push(`  '${name}': Object.freeze({\n`);
    out.push(`    deny: ${deny ? 'true' : 'false'},\n`);
    out.push('    fields: Object.freeze([\n');
    structRows.forEach((row) => {
      out.push(`      ${row},\n`);
    });
    out.push('    ]),\n');
    out.push('  }),\n');
  }
  out.push('});\n\n');
  // Round C4c-2: the closed adapter-owned family. Each seed must exist in
  // the snapshot with its round's pinned `impl` (C4k: `hand_written`;
  // C4l: `derived`); the row is derived from the
  // snapshot (member count), not hard-coded, so a mutated snapshot drifts
  // the generated text (see the drift controls).
  out.push('export const SLICE_ADAPTERS = Object.freeze({\n');
  for (const name of [...C4K_ADAPTER_ORACLE_SEEDS, ...CUSTOM_ADAPTER_ORACLE_SEEDS]) {
    if (!Object.hasOwn(types, name)) fail(`C4k adapter-owned type ${name} is missing from the snapshot`);
  }
  for (const name of C4L_ADAPTER_ORACLE_SEEDS) {
    if (!Object.hasOwn(types, name)) fail(`C4l adapter-owned type ${name} is missing from the snapshot`);
  }
  for (const name of C4M_ADAPTER_ORACLE_SEEDS) {
    if (!Object.hasOwn(types, name)) fail(`C4m adapter-owned type ${name} is missing from the snapshot`);
  }
  for (const name of C4L_SLICE_ADDITIONS) {
    if (!Object.hasOwn(types, name)) fail(`C4l selected type ${name} is missing from the snapshot`);
  }
  for (const [name, moduleName] of Object.entries(C4L_ROOT_ENUM_ADAPTER_NAMES)) {
    if (!Object.hasOwn(types, name)) fail(`C4l root enum ${name} is missing from the snapshot`);
    out.push(`  '${name}': Object.freeze({ adapter: '${moduleName}', members: 0 }),\n`);
  }
  for (const name of Object.keys(types)) {
    if (!C4K_ADAPTER_ORACLE_SEEDS.has(name) && !C4L_ADAPTER_ORACLE_SEEDS.has(name) && !C4M_ADAPTER_ORACLE_SEEDS.has(name) && !CUSTOM_ADAPTER_ORACLE_SEEDS.has(name)) continue;
    const entry = types[name]!;
    const members = (entry.fields ?? []).length;
    const isC4k = C4K_ADAPTER_ORACLE_SEEDS.has(name) || CUSTOM_ADAPTER_ORACLE_SEEDS.has(name);
    const isC4lAdapter = C4L_ADAPTER_ORACLE_SEEDS.has(name);
    if (isC4k && entry.impl !== 'hand_written') fail(`C4k adapter-owned type ${name} must be hand_written`);
    if (isC4lAdapter && entry.impl !== (ADAPTER_IMPL_OVERRIDES[name] ?? 'derived')) fail(`C4l adapter-owned type ${name} must be ${String(ADAPTER_IMPL_OVERRIDES[name] ?? 'derived')}`);
    // Round C4m: each seed carries its own pinned `impl` requirement
    // (BatchOp/QueryEntry are hand_written, the derived four are `derived`).
    if (C4M_ADAPTER_ORACLE_SEEDS.has(name) && entry.impl !== (ADAPTER_IMPL_OVERRIDES[name] ?? C4M_ADAPTER_IMPL[name])) fail(`C4m adapter-owned type ${name} must be ${String(ADAPTER_IMPL_OVERRIDES[name] ?? C4M_ADAPTER_IMPL[name])}`);
    if (C4L_SLICE_ADDITIONS.has(name) && !C4L_ROOT_ENUM_ADAPTER_NAMES[name as keyof typeof C4L_ROOT_ENUM_ADAPTER_NAMES] && !C4L_ADAPTER_MODULE_NAMES[name]) fail(`C4l slice addition ${name} has no adapter mapping`);
    const moduleName = isC4k
      ? (C4K_ADAPTER_MODULE_NAMES[name] ?? CUSTOM_ADAPTER_MODULE_NAMES[name])
      : isC4lAdapter
        ? C4L_ADAPTER_MODULE_NAMES[name]
        : C4M_ADAPTER_ORACLE_SEEDS.has(name)
          ? C4M_ADAPTER_MODULE_NAMES[name]
          : C4L_ROOT_ENUM_ADAPTER_NAMES[name as keyof typeof C4L_ROOT_ENUM_ADAPTER_NAMES];
    if (moduleName === undefined) fail(`adapter-owned type ${name} has no pinned module name`);
    out.push(`  '${name}': Object.freeze({ adapter: '${moduleName}', members: ${members} }),\n`);
  }
  out.push('});\n');
  return out.join('');
}
