/**
 * Pure generator for the wire dictionary id tables of the two roots.
 *
 * `generateIdTables(snapshot, manifestText)` validates the parsed wire
 * dictionary snapshot
 * (`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, read
 * through `clientSnapshot` of `./pinned-member-facts.ts`) and
 * returns the exact text of the generated module `ids.gen.ts`: a header
 * comment, then per root (`DbRequest`, `DbResponse`) the frozen id table
 * mapping each variant's wire name (snake_case) to `{ id, unit, rust }` in
 * declaration order (ids come from the frozen slot manifest
 * `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/
 * wire_dictionary_ledger/removal_register/slot_manifest.txt`, NOT contiguous
 * indices) plus the variant count, and the frozen payload field
 * tables (`<ROOT>_PAYLOAD_FIELDS`): for every selected struct variant the
 * field table in declaration order — member index, wire name, a type tag
 * (terminal or a nested slice type), the `option` flag, an optional `vec`
 * flag, a pinned default value `dv`, and the serde facts. Selection and the
 * pinned byte rules are the shared ones of `./generate-nested.ts` (imported;
 * the generator keeps no module state of its own). Variants
 * with any unpinned byte rule stay outside the payload tables (the codec
 * reports them as unsupported); the generator FAILS instead of guessing.
 *
 * Round C4c-2 item 2: an adapter-owned member type is admitted at a root
 * payload variant ONLY behind the closed `ROOT_ADAPTER_PAYLOAD_SEEDS`
 * gate (`get_record` from item 2; item 4 adds `tx_committed`), and
 * the pinned `with: record_id_wire` fact on the `RecordId` member is a
 * pinned byte rule (`wire/db_message.rs` lines 385, 404-420, the fixed
 * 16-byte bin form).
 *
 * Round C4d: a NEWTYPE variant whose single inner type is a slice
 * EXTERNALLY TAGGED ENUM carries the enum value itself as the variant
 * payload (the wire frame is `{root_id: <enum bytes>}`); the payload rows
 * of such a variant are emitted into the separate `<ROOT>_PAYLOAD_ENUMS`
 * table (variant wire name → inner enum type), NOT the member-map payload
 * field tables. The widening is a round fact, so the variant joins ONLY
 * behind the closed, ROOT-QUALIFIED `ROOT_ENUM_PAYLOAD_SEEDS` list in
 * `./nested-seeds.ts` (seeded: `DbRequest:repl`, DbRequest over
 * `ReplRequest`, pinned by the
 * `converted/admin_side/repl_request_tests.rs` accept frames).
 *
 * A NEWTYPE variant over an adapter-owned type (`DbResponse::Error` over
 * `WireFault`) carries that value itself as the payload; its single row names
 * the type under the wire name `0`, like the newtype rows of
 * `SLICE_EXT_ENUMS`. The scope fence (`with: scope_table_wire`) is a pinned
 * byte rule of the opaque member type `ScopeTable`. The bytes of all four
 * such roots are owned by `root/request.ts` and `root/response.ts`.
 *
 * The function is pure: it throws a clear error on a missing root, a
 * non-enum root, a duplicate variant name, an unsupported serde fact on a
 * terminal field, or a manifest/snapshot mismatch (a root or a live variant
 * slot missing from the manifest), and never mutates its input.
 * The drift test `ids/__tests__/ids-drift.test.ts` regenerates this text
 * inside the ordinary vitest run and asserts equality with the committed
 * `ids.gen.ts`, so the committed table cannot drift from the snapshot.
 */

import {
  type SnapshotField,
  type SnapshotSerdeFact,
  type SnapshotTypes,
  defaultLiteral,
  isAdapterOwnedBase,
  memberTag,
  ROOT_ADAPTER_PAYLOAD_SEEDS,
  ROOT_ENUM_PAYLOAD_SEEDS,
  selectSliceTypes,
} from './generate-nested.js';
// Round C4f: the closed base58 `with` fact map lives in the leaf seed module
// (`generate-nested.ts` imports it but does not re-export), so the boundary
// is preserved by importing the seed directly.
import { BASE58_WITH_FACTS } from './nested-seeds.js';
import { OPAQUE_HANDWRITTEN_MEMBER_TYPES } from './pinned-member-facts.js';

export { ROOT_ENUM_PAYLOAD_SEEDS };

const ROOT_NAMES = ['DbRequest', 'DbResponse'] as const;

/** The closed list of terminal type tags of the payload field tables.
 * Round C4c-1 adds `f64` (the terminal tag of the same name). */
export const TERMINAL_TYPE_TAGS = [
  'u8',
  'u16',
  'u32',
  'u64',
  'i8',
  'i16',
  'i32',
  'i64',
  'f64',
  'bool',
  'string',
  'bytes',
  'string-array',
] as const;

export type TerminalTypeTag = (typeof TERMINAL_TYPE_TAGS)[number];

/** Generated constant name of the table of a root. */
const TABLE_CONST: Record<(typeof ROOT_NAMES)[number], string> = {
  DbRequest: 'DB_REQUEST_IDS',
  DbResponse: 'DB_RESPONSE_IDS',
};

/** Generated constant name of the variant count of a root. */
const COUNT_CONST: Record<(typeof ROOT_NAMES)[number], string> = {
  DbRequest: 'DB_REQUEST_COUNT',
  DbResponse: 'DB_RESPONSE_COUNT',
};

/** Generated constant name of the terminal payload field tables of a root. */
const PAYLOAD_CONST: Record<(typeof ROOT_NAMES)[number], string> = {
  DbRequest: 'DB_REQUEST_PAYLOAD_FIELDS',
  DbResponse: 'DB_RESPONSE_PAYLOAD_FIELDS',
};

/** Generated constant name of the seeded NEWTYPE-over-slice-enum payload
 * tables of a root (round C4d). */
const PAYLOAD_ENUM_CONST: Record<(typeof ROOT_NAMES)[number], string> = {
  DbRequest: 'DB_REQUEST_PAYLOAD_ENUMS',
  DbResponse: 'DB_RESPONSE_PAYLOAD_ENUMS',
};

/** Generated field table for the typed `changes_since` reply identity. */
const CHANGES_SINCE_IDENTITY_TYPE = 'ChangesSinceResponse';
const CHANGES_SINCE_IDENTITY_WIRES = ['lineage_id', 'history_epoch'] as const;

/** Header of the generated module: no type declarations, tables and counts only. */
const MODULE_HEADER = `/**
 * GENERATED FILE - do not edit by hand.
 *
 * The numeric id tables and the payload field tables of the two wire
 * dictionary roots (DbRequest, DbResponse), plus the pinned optional
 * ChangesSinceResponse identity members. Regenerated by the pure function
 * \`generateIdTables\` in \`./generate-ids.ts\` from the snapshot
 * \`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json\` and the
 * frozen slot manifest
 * \`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/
 * wire_dictionary_ledger/removal_register/slot_manifest.txt\` (explicit ids);
 * the
 * drift test \`ids/__tests__/ids-drift.test.ts\` regenerates this text and
 * asserts equality with the committed file. Payload rows may carry a \`vec\`
 * flag (\`Vec\` of a nested slice type) and a pinned default value \`dv\` (the
 * Rust \`default\`), and a member type may name a nested slice type. The
 * seeded NEWTYPE-over-slice-enum payload variants (round C4d) carry their
 * enum type in \`<ROOT>_PAYLOAD_ENUMS\`.
 */
`;

interface SnapshotVariant {
  readonly name: string;
  readonly wire: string;
  readonly shape: string;
  readonly fields: readonly SnapshotField[];
}

function asRecord(value: unknown, what: string): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error(`wire dictionary: ${what} must be an object`);
  }
  return value as Record<string, unknown>;
}

function readRootVariants(snapshot: unknown): Map<(typeof ROOT_NAMES)[number], readonly SnapshotVariant[]> {
  const top = asRecord(snapshot, 'snapshot');
  const roots = top['roots'];
  if (!Array.isArray(roots)) {
    throw new Error('wire dictionary: snapshot.roots must be an array of root names');
  }
  for (const rootName of roots) {
    if (typeof rootName !== 'string') {
      throw new Error('wire dictionary: snapshot.roots must be an array of root names');
    }
  }
  const types = asRecord(top['types'], 'snapshot.types');
  const result = new Map<(typeof ROOT_NAMES)[number], readonly SnapshotVariant[]>();
  for (const root of ROOT_NAMES) {
    if (!roots.includes(root)) {
      throw new Error(`wire dictionary: missing root ${root} in snapshot.roots`);
    }
    if (!(root in types)) {
      throw new Error(`wire dictionary: missing type entry for root ${root} in snapshot.types`);
    }
    const type = asRecord(types[root], `snapshot.types.${root}`);
    if (type['kind'] !== 'enum') {
      throw new Error(`wire dictionary: root ${root} has kind ${String(type['kind'])}, expected 'enum'`);
    }
    if (!Array.isArray(type['variants'])) {
      throw new Error(`wire dictionary: root ${root} is not an enum with a variants list`);
    }
    const variants: SnapshotVariant[] = [];
    const seenNames = new Set<string>();
    const seenWires = new Set<string>();
    for (const raw of type['variants']) {
      const variant = asRecord(raw, `variant of root ${root}`);
      const name = variant['name'];
      const wire = variant['wire'];
      const shape = variant['shape'];
      if (typeof name !== 'string' || name.length === 0) {
        throw new Error(`wire dictionary: variant of root ${root} has no Rust name`);
      }
      if (typeof wire !== 'string' || wire.length === 0) {
        throw new Error(`wire dictionary: variant ${root}.${name} has no wire name`);
      }
      if (shape !== 'unit' && shape !== 'struct' && shape !== 'newtype') {
        throw new Error(`wire dictionary: variant ${root}.${name} has unknown shape ${String(shape)}`);
      }
      const rawFields = variant['fields'];
      const fields: SnapshotField[] = [];
      if (rawFields !== undefined) {
        if (!Array.isArray(rawFields)) {
          throw new Error(`wire dictionary: variant ${root}.${name} has a non-array fields list`);
        }
        rawFields.forEach((rawField, index) => {
          const field = asRecord(rawField, `field ${index} of ${root}.${name}`);
          const fieldWire = field['wire'];
          const fieldType = field['type'];
          if (typeof fieldWire !== 'string' || fieldWire.length === 0) {
            throw new Error(`wire dictionary: field ${index} of ${root}.${name} has no wire name`);
          }
          if (typeof fieldType !== 'string' || fieldType.length === 0) {
            throw new Error(`wire dictionary: field ${index} of ${root}.${name} has no type`);
          }
          const serde: SnapshotSerdeFact[] = [];
          const rawSerde = field['serde'];
          if (rawSerde !== undefined) {
            if (!Array.isArray(rawSerde)) {
              throw new Error(`wire dictionary: field ${index} of ${root}.${name} has a non-array serde list`);
            }
            for (const rawFact of rawSerde) {
              const fact = asRecord(rawFact, `serde fact of field ${index} of ${root}.${name}`);
              const factName = fact['name'];
              if (typeof factName !== 'string' || factName.length === 0) {
                throw new Error(`wire dictionary: serde fact of field ${index} of ${root}.${name} has no name`);
              }
              const factValue = fact['value'];
              serde.push(factValue === undefined ? { name: factName } : { name: factName, value: String(factValue) });
            }
          }
          fields.push({ wire: fieldWire, type: fieldType, serde });
        });
      }
      if (seenNames.has(name)) {
        throw new Error(`wire dictionary: duplicate variant name ${root}.${name}`);
      }
      if (seenWires.has(wire)) {
        throw new Error(`wire dictionary: duplicate variant wire name ${root}.${wire}`);
      }
      seenNames.add(name);
      seenWires.add(wire);
      variants.push({ name, wire, shape, fields });
    }
    result.set(root, variants);
  }
  return result;
}

/** Parsed slot manifest slots of one root. */
interface RootSlots {
  readonly live: Map<string, number>;
  readonly reserved: Set<number>;
}

/** Fail-closed parser of the frozen slot manifest text. */
function parseManifest(manifestText: string): Map<string, RootSlots> {
  const result = new Map<string, RootSlots>();
  const perRoot = (): { live: Map<string, number>; reserved: Set<number> } => ({
    live: new Map(),
    reserved: new Set(),
  });
  for (const [lineNo, rawLine] of manifestText.split('\n').entries()) {
    const line = rawLine.trimEnd();
    if (line === '' || line.startsWith('#')) continue;
    const columns = line.split('\t');
    if (columns.length !== 4) {
      throw new Error(
        `wire dictionary manifest: line ${lineNo + 1} has ${columns.length} columns, expected 4 tab-separated`,
      );
    }
    const [root, idText, name, state] = columns as [string, string, string, string];
    if (idText === '' || String(Number.parseInt(idText, 10)) !== idText) {
      throw new Error(`wire dictionary manifest: line ${lineNo + 1} has a non-canonical id '${idText}'`);
    }
    const id = Number.parseInt(idText, 10);
    if (root === '' || name === '') {
      throw new Error(`wire dictionary manifest: line ${lineNo + 1} has an empty root or name`);
    }
    if (state !== 'live' && state !== 'reserved') {
      throw new Error(`wire dictionary manifest: line ${lineNo + 1} has unknown state '${state}'`);
    }
    const slots = result.get(root) ?? perRoot();
    result.set(root, slots);
    if ([...slots.live.values()].includes(id) || slots.reserved.has(id)) {
      throw new Error(`wire dictionary manifest: duplicate id ${root}.${id}`);
    }
    if (state === 'live') {
      if (slots.live.has(name)) {
        throw new Error(`wire dictionary manifest: duplicate live name ${root}.${name}`);
      }
      slots.live.set(name, id);
    } else {
      slots.reserved.add(id);
    }
  }
  return result;
}

function emitRoot(
  root: (typeof ROOT_NAMES)[number],
  variants: readonly SnapshotVariant[],
  slots: RootSlots | undefined,
): string {
  if (slots === undefined) {
    throw new Error(`wire dictionary manifest: missing root ${root}`);
  }
  const entries = variants.map((variant) => {
    const id = slots.live.get(variant.name);
    if (id === undefined) {
      throw new Error(`wire dictionary manifest: missing live slot for ${root}.${variant.name}`);
    }
    return `  '${variant.wire}': Object.freeze({ id: ${id}, unit: ${variant.shape === 'unit'}, rust: '${variant.name}' }),`;
  });
  const table = `export const ${TABLE_CONST[root]} = Object.freeze({
${entries.join('\n')}
});`;
  return `${table}

export const ${COUNT_CONST[root]} = ${variants.length};`;
}

/** One emitted row of a payload field table. */
interface PayloadFieldRow {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly option: boolean;
  /** True for `Vec` of a nested slice type. */
  readonly vec?: true;
  /** Pinned Rust `default` value literal, when the member has one. */
  readonly dv?: string;
  /** Serde facts as `[name]` or `[name, value]` pairs, faithful to the snapshot. */
  readonly serde: readonly SerdeFact[];
}

/** One serde fact: `[name]` for a valueless attribute, `[name, value]` otherwise. */
type SerdeFact = readonly [name: string] | readonly [name: string, value: string];

/**
 * Whether `memberTag` can classify a member at all: a terminal type, `bytes`,
 * a `Vec` of a slice type, or a bare slice type. Selection-only, non-throwing
 * slice-membership probe mirroring `memberTag`'s unwrapping (`Option` once,
 * then terminal / `Vec<u8>` / `Vec<slice>` / bare slice); it never inspects
 * serde facts — strict validation stays in `memberTag` and runs only on
 * selected variants.
 */
function memberSupported(field: SnapshotField, sliceTypes: ReadonlySet<string>): boolean {
  let type = field.type;
  const optionMatch = /^Option<(.+)>$/.exec(type);
  if (optionMatch !== null) type = optionMatch[1]!;
  if (type === 'bool' || type === 'String' || type === 'Vec<String>') return true;
  if (type === 'usize' || type === 'f64') return true;
  if (/^\[String; \d+\]$/.test(type)) return true;
  if (/^[ui](8|16|32|64)$/.test(type)) return true;
  // `Vec<u8>` is terminal `bytes` ONLY under `with: serde_bytes`; an
  // unannotated `Vec<u8>` is not admissible.
  if (type === 'Vec<u8>') {
    return (field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes');
  }
  const vecMatch = /^Vec<(.+)>$/.exec(type);
  if (vecMatch !== null) {
    const base = shortName(vecMatch[1]!);
    return sliceTypes.has(base) || isAdapterOwnedBase(base) || OPAQUE_HANDWRITTEN_MEMBER_TYPES.has(base);
  }
  return sliceTypes.has(shortName(type)) || isAdapterOwnedBase(shortName(type));
}

/** Rust type name of a path-carrying type text (`crate::x::Y` → `Y`). */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
}

/**
 * The terminal payload field rows of a root variant, or `undefined` when the
 * variant is not selected. A variant is selected when it is a non-empty
 * STRUCT whose every member is terminal or a nested slice type, or a NEWTYPE
 * whose single inner type is a slice STRUCT (the payload is that struct's
 * member table, keyed by the inner struct's declaration indices) or a seeded
 * adapter-owned type (the payload is that value; one row names its type). A
 * non-unit STRUCT variant with any member outside the slice is simply not
 * selected: it is excluded before strict validation, so `memberTag` is
 * never invoked on its fields. For selected variants, fails closed on a serde fact whose byte rule is not
 * pinned: `skip_serializing_if` only for the four pinned predicates,
 * `deserialize_with` only for the bytes-neutral `deserialize_tx_isolation`
 * (pinned by `ops/batch/req/options/deserialization.rs` and
 * `wire/db_message.rs`), `with` only for `serde_bytes` on `Vec<u8>`,
 * (round C4c-2 continuation) `record_id_wire` on `RecordId` and
 * `scope_table_wire` on `Vec<ScopeTable>`.
 */
function payloadEnumType(
  root: (typeof ROOT_NAMES)[number],
  variant: SnapshotVariant,
  sliceTypes: ReadonlySet<string>,
  snapshotTypes: SnapshotTypes,
): string | undefined {
  if (variant.shape !== 'newtype' || variant.fields.length !== 1) return undefined;
  const inner = variant.fields[0]!.type;
  const base = inner.includes('::') ? inner.slice(inner.lastIndexOf('::') + 2) : inner;
  // Root-qualified selection is separate for the request and response roots.
  if (!sliceTypes.has(base) || !ROOT_ENUM_PAYLOAD_SEEDS.has(`${root}:${variant.wire}`)) return undefined;
  const entry = snapshotTypes[base];
  if (entry === undefined || entry.kind !== 'enum') return undefined;
  // Round C4d: the inner enum must be EXTERNALLY TAGGED (no enum-level
  // `flatten`) and NOT an already-selected ALL-UNIT enum (at least one
  // non-unit variant) — an all-unit enum carries no enum payload grammar.
  if ((entry.serde ?? []).some((fact) => fact.name === 'flatten')) return undefined;
  return (entry.variants ?? []).some((variant) => variant.shape !== 'unit') ? base : undefined;
}

function payloadFieldRows(
  root: (typeof ROOT_NAMES)[number],
  variant: SnapshotVariant,
  sliceTypes: ReadonlySet<string>,
  snapshotTypes: SnapshotTypes,
): readonly PayloadFieldRow[] | undefined {
  if (variant.shape === 'unit' || variant.fields.length === 0) {
    return undefined;
  }
  // Round C4d: a seeded NEWTYPE-over-slice-ENUM variant is NOT a member-map
  // payload; it emits into `<ROOT>_PAYLOAD_ENUMS` (see `emitPayloadEnums`).
  if (payloadEnumType(root, variant, sliceTypes, snapshotTypes) !== undefined) {
    return undefined;
  }
  // Round C4f root-generator gap: a STRUCT payload variant whose OWN direct
  // fields carry any C4f base58 `with` fact (any key of
  // `BASE58_WITH_FACTS`: `crate::wire::record_id_string` /
  // `id_as_base58_string` / `crate::wire::record_id_string::option`) stays
  // OUTSIDE the payload tables — no explicitly closed root seed for a base58
  // member exists (none exists now), and the `get_record` adapter seed pins
  // ONLY `with: record_id_wire` on `RecordId`, never a mutated base58 form.
  // The check is over the variant's DIRECT members only: a NEWTYPE whose
  // single inner type is itself a slice struct is untouched (its members are
  // the inner struct's, already governed by the slice seed rules).
  if (
    variant.shape !== 'newtype' &&
    variant.fields.some((field) =>
      (field.serde ?? []).some((fact) => fact.name === 'with' && fact.value !== undefined && Object.hasOwn(BASE58_WITH_FACTS, fact.value)),
    )
  ) {
    return undefined;
  }
  // Round C4c-2 adapter gate: a STRUCT variant whose eligibility rides an
  // adapter-owned member joins ONLY through `ROOT_ADAPTER_PAYLOAD_SEEDS`
  // (the same fail-closed rule as the nested `ADAPTER_MEMBER_STRUCT_SEEDS`).
  // An unseeded rider stays excluded so
  // it keeps reporting as an unsupported root variant.
  if (
    variant.fields.some((field) => {
      let type = field.type;
      const optionMatch = /^Option<(.+)>$/.exec(type);
      if (optionMatch !== null) type = optionMatch[1]!;
      const vecMatch = /^Vec<(.+)>$/.exec(type);
      return isAdapterOwnedBase(shortName(vecMatch === null ? type : vecMatch[1]!));
    }) &&
    !ROOT_ADAPTER_PAYLOAD_SEEDS.has(variant.wire)
  ) {
    return undefined;
  }
  const innerStructOfNewtype = (): SnapshotVariant | undefined => {
    if (variant.shape !== 'newtype' || variant.fields.length !== 1) return undefined;
    const inner = variant.fields[0]!.type;
    const base = inner.includes('::') ? inner.slice(inner.lastIndexOf('::') + 2) : inner;
    if (sliceTypes.has(base)) {
      const entry = snapshotTypes[base];
      if (entry !== undefined && entry.kind === 'struct') {
        return {
          name: base,
          wire: variant.wire,
          shape: 'struct',
          fields: entry.fields ?? [],
        };
      }
    }
    return undefined;
  };
  const wrapsAdapterOwned = variant.shape === 'newtype' && variant.fields.length === 1 && isAdapterOwnedBase(shortName(variant.fields[0]!.type));
  const selectedStruct = innerStructOfNewtype() ?? (variant.shape === 'newtype' && !wrapsAdapterOwned ? undefined : variant);
  if (selectedStruct === undefined) {
    return undefined;
  }
  const source =
    selectedStruct === variant && !selectedStruct.fields.every((field) => memberSupported(field, sliceTypes))
      ? undefined
      : selectedStruct;
  if (source === undefined) {
    return undefined;
  }
  const rows: PayloadFieldRow[] = source.fields.map((field, index) => {
    const { option, vec, tag, len } = memberTag(field, sliceTypes);
    // The payload row table has no length column: a fixed `[String; N]` root
    // member would silently lose its length check, so the generator fails closed.
    if (len !== undefined) {
      throw new Error(`root payload member "${field.wire}" is a fixed-length array: the payload row table has no length column`);
    }
    const dv = defaultLiteral(field);
    const serdePairs: SerdeFact[] = (field.serde ?? []).map((fact) =>
      fact.value === undefined ? ([fact.name] as const) : ([fact.name, fact.value] as const),
    );
    return {
      index,
      wire: field.wire,
      type: tag,
      option,
      vec: vec ? true : undefined,
      dv,
      serde: serdePairs,
    };
  });
  return rows;
}

function emitPayloadFields(
  root: (typeof ROOT_NAMES)[number],
  variants: readonly SnapshotVariant[],
  sliceTypes: ReadonlySet<string>,
  snapshotTypes: SnapshotTypes,
): string {
  const entries: string[] = [];
  for (const variant of variants) {
    const rows = payloadFieldRows(root, variant, sliceTypes, snapshotTypes);
    if (rows === undefined) {
      continue;
    }
    const rowText = rows
      .map((row) => {
        const parts = [
          `index: ${row.index}`,
          `wire: '${row.wire}'`,
          `type: '${row.type}'`,
          `option: ${row.option}`,
        ];
        if (row.vec === true) parts.push('vec: true');
        if (row.dv !== undefined) parts.push(`dv: ${row.dv}`);
        parts.push(
          `serde: [${row.serde
            .map((fact) => (fact.length === 1 ? `['${fact[0]}']` : `['${fact[0]}', '${fact[1]}']`))
            .join(', ')}]`,
        );
        return `    Object.freeze({ ${parts.join(', ')} }),`;
      })
      .join('\n');
    entries.push(`  '${variant.wire}': Object.freeze([
${rowText}
  ]),`);
  }
  return `export const ${PAYLOAD_CONST[root]} = Object.freeze({
${entries.join('\n')}
});`;
}

/** The seeded NEWTYPE-over-slice-ENUM payload table of a root (round C4d):
 * variant wire name → inner enum type; empty for a root without seeds. */
function emitPayloadEnums(
  root: (typeof ROOT_NAMES)[number],
  variants: readonly SnapshotVariant[],
  sliceTypes: ReadonlySet<string>,
  snapshotTypes: SnapshotTypes,
): string {
  const entries: string[] = [];
  for (const variant of variants) {
    const type = payloadEnumType(root, variant, sliceTypes, snapshotTypes);
    if (type === undefined) {
      continue;
    }
    entries.push(`  '${variant.wire}': '${type}',`);
  }
  if (entries.length === 0) {
    return '';
  }
  return `export const ${PAYLOAD_ENUM_CONST[root]} = Object.freeze({
${entries.join('\n')}
});`;
}

/**
 * Validate the parsed wire dictionary snapshot and return the exact text of
 * the generated id table module `ids.gen.ts` (LF line endings, two-space
 * indent, single quotes, trailing newline).
 */
export function generateIdTables(snapshot: unknown, manifestText: string): string {
  const manifest = parseManifest(manifestText);
  const roots = readRootVariants(snapshot);
  const snapshotTypes: SnapshotTypes =
    (snapshot as { types?: SnapshotTypes }).types ?? {};
  const sliceTypes = selectSliceTypes(snapshot as Parameters<typeof selectSliceTypes>[0]);
  const sections = [
    ...ROOT_NAMES.map((root) => emitRoot(root, roots.get(root)!, manifest.get(root))),
    ...ROOT_NAMES.map((root) => emitPayloadFields(root, roots.get(root)!, sliceTypes, snapshotTypes)),
    ...ROOT_NAMES.map((root) => emitPayloadEnums(root, roots.get(root)!, sliceTypes, snapshotTypes)),
  ].filter((section) => section.length > 0);
  const changesSince = snapshotTypes[CHANGES_SINCE_IDENTITY_TYPE];
  if (changesSince === undefined || changesSince.kind !== 'struct') {
    throw new Error(`wire dictionary: missing struct type ${CHANGES_SINCE_IDENTITY_TYPE}`);
  }
  const identityFields = changesSince.fields ?? [];
  const identityRows = CHANGES_SINCE_IDENTITY_WIRES.map((wire) => {
    const index = identityFields.findIndex((field) => field.wire === wire);
    if (index < 0) {
      throw new Error(`wire dictionary: ${CHANGES_SINCE_IDENTITY_TYPE} missing identity field ${wire}`);
    }
    const field = identityFields[index]!;
    const rawType = /^Option<(.+)>$/.exec(field.type)?.[1];
    const tag = rawType === 'String' ? 'string' : rawType === 'u64' ? 'u64' : undefined;
    if (tag === undefined) {
      throw new Error(`wire dictionary: ${CHANGES_SINCE_IDENTITY_TYPE}.${wire} must be Option<String> or Option<u64>`);
    }
    const serde = field.serde ?? [];
    const allowed = new Set(['default', 'skip_serializing_if', 'deserialize_with']);
    if (serde.some((fact) => !allowed.has(fact.name)) ||
      serde.some((fact) => fact.name === 'skip_serializing_if' && fact.value !== 'Option::is_none') ||
      serde.some((fact) => fact.name === 'deserialize_with' &&
        (wire !== 'history_epoch' || fact.value !== 'super::u64_wire::deserialize_option'))) {
      throw new Error(`wire dictionary: ${CHANGES_SINCE_IDENTITY_TYPE}.${wire} has unsupported serde facts`);
    }
    if (!serde.some((fact) => fact.name === 'default') || !serde.some((fact) => fact.name === 'skip_serializing_if')) {
      throw new Error(`wire dictionary: ${CHANGES_SINCE_IDENTITY_TYPE}.${wire} must be defaulted and skipped when None`);
    }
    const serdePairs: SerdeFact[] = serde.map((fact) =>
      fact.value === undefined ? ([fact.name] as const) : ([fact.name, fact.value] as const),
    );
    return `  Object.freeze({ index: ${index}, wire: '${wire}', type: '${tag}', option: true, dv: null, serde: [${serdePairs
      .map((fact) => (fact.length === 1 ? `['${fact[0]}']` : `['${fact[0]}', '${fact[1]}']`))
      .join(', ')}] }),`;
  });
  const changesSinceTable = `export const CHANGES_SINCE_IDENTITY_FIELDS = Object.freeze([\n${identityRows.join('\n')}\n]);`;
  return `${MODULE_HEADER}
${sections.join('\n\n')}

${changesSinceTable}
`;
}
