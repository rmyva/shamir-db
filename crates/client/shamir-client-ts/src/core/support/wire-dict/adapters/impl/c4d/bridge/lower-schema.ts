/**
 * The TYPE-DRIVEN lowering engine of the numeric dial bridge (task #2210,
 * lane A2; report 2026-12-14 §2).
 *
 * Input: the value the public builders produce — the Rust NAMED serde form
 * of the query language (`{op:"eq",field:["age"],value:1}`,
 * `{insert_into:"users",values:[{a:1}]}`, `{mode:"bounded",timeout_ms:5}`).
 * Output: the wire-dictionary adapter's named form — the same type, with
 * enums discriminated by `variant`, data values as `{entries}` trees and
 * table refs as `{repo,table}`. Encoding those bytes is the adapters' job
 * (`SLICE_CODEC`, `root/request.ts`); this module never writes bytes.
 *
 * The mapping is driven by the GENERATED tables of
 * `ids/generated/nested.gen.ts` — the same tables `root/nested.ts` encodes
 * with — so coverage is a property of the schema, not of a hand-written
 * match: every declared member of every slice struct has an expected type,
 * every generated enum a variant table. A member type with no rule here is a
 * typed refusal (`BridgeUnsupportedError`), never a passthrough guess.
 *
 * Three serde facts decide how a generated externally tagged enum's NAMED
 * form reads (`EXT_ENUM_NAMED`): the internal tag key when Rust tags the
 * enum (`tag="type"`, `tag="mode"`, …), the untagged container forms the
 * builders emit (`#[serde(untagged)]` scalars / single-key structs / a path
 * or null), and plain external tagging. `EXTERNAL_NAMED` names the enums
 * whose named form is plain external tagging; a new generated enum in
 * neither table fails the pinned test in `__tests__/bridge-schema.test.ts`.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import {
  SLICE_ADAPTERS,
  SLICE_ENUMS,
  SLICE_EXT_ENUMS,
  SLICE_NEWTYPES,
  SLICE_STRUCTS,
} from '../../../../ids/generated/nested.gen.js';
import { isCopiedFloat, isMigrationFloat } from '../../../../../../builders/admin/schema-migration/model/float.js';
import type { RootStructField } from '../../../../root/common.js';
import type { RefTarget } from '../query-path.js';

/** Raised for a type the bridge cannot lower (a typed TODO, never a guess). */
export class BridgeUnsupportedError extends Error {
  readonly code = 'bridge_unsupported';

  constructor(message: string) {
    super(message);
    this.name = 'BridgeUnsupportedError';
  }
}

/**
 * The per-repo dictionary lowering scope (FK1-D §4, task #2333): lowers
 * field spellings to FieldIds through the authorization-delivered
 * `DictionaryCache` and applies the ONE op-61 touch on a miss. `incarnation`
 * is the exact server-issued Inc — the scope table `[repo, Inc]` attached to
 * the batch wire is never a placeholder. Structural: implemented by the
 * support layer's `RepoDictionaryScope` (test doubles may mirror it).
 */
export interface BridgeDictionary {
  repo(): string;
  incarnation(): Uint8Array;
  field(name: string): bigint | undefined;
  touch(names: readonly string[]): ReadonlyMap<string, bigint>;
}

/**
 * Per-call lowering context. `operandSlot` marks the three QueryValue write
 * slots (`UpdateOp.set`, `SetOp.key`/`value`) whose executable `$`-operands
 * ride the operand extension (`ops/write/operand.rs`). `aliasSlots` carries
 * the alias-to-OpSlot lowering of one request tree (`lower-batch.ts`): the
 * wire map keys and the `after` / `return_only` / `$query` references are
 * NUMERIC OpSlots (field-id-wire.md §7); the string alias exists only on the
 * public TS side. `dictionary` carries the per-repo scope that lowers INSERT
 * row keys to FieldIds and auto-attaches the `[repo, Inc]` scope table.
 * `dictionaries` carries the per-repo scopes of a MULTI-repo batch
 * (field-id-wire.md §A member 13 / §B.6): an op lowers through the scope of
 * the repo its own table reference addresses, and the outermost batch
 * attaches every pair in scope order. `nestedBatch` marks a NESTED body
 * (SubBatchOp / ForEachOp): it inherits the outermost scope table, so the
 * auto-attach never emits `scopes` on it.
 */
export interface BridgeContext {
  readonly operandSlot?: true;
  /** Inside a `Filter`: literals here are only compared. */
  readonly comparison?: true;
  readonly aliasSlots?: ReadonlyMap<string, string>;
  /** What each alias of the current body produces (`$query` paths). */
  readonly refs?: ReadonlyMap<string, RefTarget>;
  readonly bindingSlots?: ReadonlyMap<string, string>;
  readonly nestedBatch?: true;
  readonly dictionaries?: ReadonlyMap<string, BridgeDictionary>;
  readonly dictionary?: BridgeDictionary;
  /** The repository of the operation being lowered; field paths resolve through its dictionary scope. */
  readonly repository?: string;
  /** Tracks the active BatchOp while collecting operation-sensitive field names. */
  readonly enterOperation?: (wire: string) => () => void;
}

/** Lower one value of the named slice type. */
export type LowerFn = (type: string, value: unknown, ctx?: BridgeContext) => unknown;

/** A per-type override: `(value, ctx, lower) => adapter named form`. */
export type TypeLowerer = (value: unknown, ctx: BridgeContext, lower: LowerFn) => unknown;

export interface StructTable {
  readonly deny: boolean;
  readonly fields: readonly RootStructField[];
}

export interface ExtEnumVariantRow {
  readonly index: number;
  readonly wire: string;
  readonly unit: boolean;
  readonly newtype?: true;
  readonly fields: readonly RootStructField[];
}

export interface ExtEnumTable {
  readonly deny: boolean;
  readonly plain?: true;
  readonly variants: readonly ExtEnumVariantRow[];
}

const ENUMS: Readonly<Record<string, readonly string[]>> = SLICE_ENUMS;
const STRUCTS = SLICE_STRUCTS as unknown as Readonly<Record<string, StructTable>>;
const EXT_ENUMS = SLICE_EXT_ENUMS as unknown as Readonly<Record<string, ExtEnumTable>>;
const NEWTYPES: Readonly<Record<string, string>> = SLICE_NEWTYPES;
const ADAPTER_OWNED = SLICE_ADAPTERS as unknown as Readonly<Record<string, unknown>>;

/** The closed terminal type tags of the generated payload tables. */
const TERMINAL_TAGS: ReadonlySet<string> = new Set([
  'u8', 'u16', 'u32', 'u64', 'i8', 'i16', 'i32', 'i64', 'f64',
  'bool', 'string', 'bytes', 'string-array', 'byte-array',
  'record-id-base58', 'u64-string', 'bin16', 'u64-array',
]);

const INTEGER_TAGS: ReadonlySet<string> = new Set([
  'u8', 'u16', 'u32', 'u64', 'i8', 'i16', 'i32', 'i64',
]);

/** The named-form rule of a generated externally tagged enum. */
type NamedRule =
  | { readonly kind: 'tagged'; readonly tag: string }
  | { readonly kind: 'untagged-scalar' }
  | { readonly kind: 'untagged-path-or-null' }
  | { readonly kind: 'untagged-single-key' };

/**
 * The enums whose serde named form is NOT plain external tagging. Every
 * other generated ext enum reads as `{wire: payload}` / the bare wire string
 * for a unit variant (see `EXTERNAL_NAMED`).
 */
export const EXT_ENUM_NAMED: Readonly<Record<string, NamedRule>> = Object.freeze({
  // Internally tagged (`#[serde(tag = "...")]`, mode-aware remote derives).
  SelectItem: { kind: 'tagged', tag: 'type' },
  SelectExpr: { kind: 'tagged', tag: 'op' },
  Pagination: { kind: 'tagged', tag: 'mode' },
  Temporal: { kind: 'tagged', tag: 'kind' },
  VisibilityWait: { kind: 'tagged', tag: 'mode' },
  VisibilityState: { kind: 'tagged', tag: 'state' },
  ListOp: { kind: 'tagged', tag: 'list' },
  ActivityRow: { kind: 'tagged', tag: 'kind' },
  // `#[serde(untagged)]`: the payload alone, no tag.
  AggregateField: { kind: 'untagged-path-or-null' },
  NumDto: { kind: 'untagged-scalar' },
  SelectExprValue: { kind: 'untagged-scalar' },
  GroupRef: { kind: 'untagged-single-key' },
  ResourceRef: { kind: 'untagged-single-key' },
});

/**
 * The generated ext enums whose named form is plain external tagging
 * (`At`, `SubAction`, `DdlOpKind`, `DdlOpState`, `PurgeScope`, `Actor`, `MetricValue`, and
 * the two replication roots — those two are adapter-owned and
 * ADAPTER_PASSTHROUGH).
 */
export const EXTERNAL_NAMED: ReadonlySet<string> = new Set([
  'At', 'SubAction', 'DdlOpKind', 'DdlOpState', 'PurgeScope',
  // `Actor` (the replicated-pull DTO enum, shamir-types access.rs) carries NO
  // enum-level serde facts in the snapshot (serde: []), so its NAMED form is
  // plain external tagging: `{wire: payload}`, the bare wire string for the
  // unit variant `System`. Its numeric enum IDs are pinned by the shared Rust
  // oracle `wire/tests/replicated/event_tests.rs`
  // (System / Admin(42) / User(73)).
  'Actor',
  'ReplRequest', 'ReplResponse',
  'MetricValue',
]);

/**
 * Adapter-owned types whose adapter named form IS the builder's serde form,
 * so the bridge forwards them untouched. The five names that need a
 * translation are owned by the handler map instead (`BatchOp`,
 * `QueryEntry`, `BatchRequest`, `SubBatchOp`, `ForEachOp`, `SubscribeOp`,
 * `DeliverMode` in `lower-batch.ts`; `TableRef`, `Filter`, `FilterValue`,
 * `QueryValue` in `lower-batch.ts`/`lower-filter.ts`/`lower-value.ts`).
 */
export const ADAPTER_PASSTHROUGH: ReadonlySet<string> = new Set([
  'ReplRequest', 'ReplResponse', 'ListActivityReq', 'ListShapeStatsReq',
  'ResetShapeStatsReq', 'DurabilityOverride', 'TransactionInfo',
  'InsertedRecord', 'QueryRecord', 'FieldRuleDto',
  'SchemaMigrationSubmission', 'SchemaMigrationMetadata',
  'SchemaMigrationFunctionDependencies', 'SchemaMigrationOp', 'SchemaMigrationAdminOp', 'RecordId',
  'ByteBuf', 'BatchResponse', 'WireFault',
]);

/** The generated struct table of one type, or `undefined`. */
export function structTable(type: string): StructTable | undefined {
  return Object.hasOwn(STRUCTS, type) ? STRUCTS[type] : undefined;
}

/** The generated extern-tagged enum table of one type, or `undefined`. */
export function extEnumTable(type: string): ExtEnumTable | undefined {
  return Object.hasOwn(EXT_ENUMS, type) ? EXT_ENUMS[type] : undefined;
}

/** The wire names of one unit enum (declaration order), or `undefined`. */
export function unitEnumVariants(type: string): readonly string[] | undefined {
  return Object.hasOwn(ENUMS, type) ? ENUMS[type] : undefined;
}

function refuse(message: string): never {
  throw new BridgeUnsupportedError(message);
}

function shapeError(message: string): never {
  throw new WireStrictError('invalid-shape', message);
}

/** A plain record: an object that is neither an array nor a binary buffer. */
export function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

/**
 * Refuses an object in a value position that would be sent as something else:
 * a `Date`, `Map`, `Set` or other built-in (as a map of its own keys, usually
 * none), an object with `toJSON` (without it), a class instance without own
 * members (as an empty map), a copied float (as a map with its number).
 */
export function requirePlainObject(value: unknown, label: string): void {
  const tag = Object.prototype.toString.call(value);
  let problem: string | undefined;
  if (tag !== '[object Object]') {
    problem = `a ${tag.slice(8, -1)}`;
  } else if (isCopiedFloat(value as object)) {
    problem = 'a copy of a float (call float after copying)';
  } else if (typeof (value as { toJSON?: unknown }).toJSON === 'function') {
    problem = 'an object with toJSON (pass its result)';
  } else {
    const prototype = Object.getPrototypeOf(value) as object | null;
    // Any realm's `Object.prototype` has no prototype of its own.
    const plain = prototype === null || Object.getPrototypeOf(prototype) === null;
    if (!plain && Object.keys(value as object).length === 0) problem = 'a class instance without own members';
  }
  if (problem !== undefined) shapeError(`${label} takes plain objects only, not ${problem}`);
}

/** The single own key of a record, or `undefined` for zero/two-plus keys. */
function singleOwnKey(record: Record<string, unknown>): string | undefined {
  const keys = Object.keys(record);
  return keys.length === 1 ? keys[0] : undefined;
}

/** Check a terminal member against its declared type tag (early failure). */
export function checkTerminal(type: string, value: unknown, label: string): unknown {
  if (value === null || value === undefined) {
    shapeError(`${label}: a required ${type} member cannot be null`);
  }
  if (INTEGER_TAGS.has(type)) {
    if (typeof value === 'number' ? !Number.isSafeInteger(value) : typeof value !== 'bigint') {
      shapeError(`${label}: ${type} member requires a safe integer number or a bigint, got ${String(value)}`);
    }
    return value;
  }
  switch (type) {
    case 'f64':
      if (!Number.isFinite(value)) shapeError(`${label}: f64 member requires a finite number`);
      return value;
    case 'bool':
      if (typeof value !== 'boolean') shapeError(`${label}: bool member requires a boolean`);
      return value;
    case 'string':
    case 'record-id-base58':
      if (typeof value !== 'string') shapeError(`${label}: ${type} member requires a string`);
      return value;
    case 'bytes':
      if (!(value instanceof Uint8Array)) shapeError(`${label}: bytes member requires a Uint8Array`);
      return value;
    case 'string-array':
      if (!Array.isArray(value) || value.some((item) => typeof item !== 'string')) {
        shapeError(`${label}: string-array member requires an array of strings`);
      }
      return value;
    case 'u64-array':
      if (!Array.isArray(value) || value.some((item) => typeof item === 'number' ? !Number.isSafeInteger(item) : typeof item !== 'bigint')) {
        shapeError(`${label}: u64-array member requires an array of unsigned field-id integers`);
      }
      return value;
    case 'byte-array':
      if (!Array.isArray(value) && !(value instanceof Uint8Array)) {
        shapeError(`${label}: byte-array member requires an array of bytes`);
      }
      return value;
    case 'bin16':
      // The `Inc` fence of the interner ops: exactly 16 bytes (a MessagePack BIN16 on the wire).
      if (!(value instanceof Uint8Array) || value.length !== 16) {
        shapeError(`${label}: bin16 member requires a 16-byte Uint8Array`);
      }
      return value;
    case 'u64-string':
      if (!Array.isArray(value) || value.some((pair) => !Array.isArray(pair) || pair.length !== 2)) {
        shapeError(`${label}: u64-string member requires an array of [u64, string] pairs`);
      }
      return value;
    default:
      return refuse(`${label}: unknown terminal type tag "${type}"`);
  }
}

/** The variant row named `wire`, or a typed refusal. */
function variantRow(type: string, wire: string, table: ExtEnumTable): ExtEnumVariantRow {
  const row = table.variants.find((candidate) => candidate.wire === wire);
  if (row === undefined) {
    shapeError(`${type} has no variant "${wire}" (variants: ${table.variants.map((v) => v.wire).join(', ')})`);
  }
  return row;
}

/**
 * Whether `null` says that this member is absent. For one `FilterValue` it is
 * the value null: an aggregate over null counts nothing, a rule stores it. Only
 * the member that is left out is absent there.
 */
function nullIsAbsent(field: RootStructField): boolean {
  return field.option && (field.type !== 'FilterValue' || field.vec === true);
}

/**
 * Lower the member map of one variant into the adapter's discriminated
 * object `{variant, ...members}`. Members are matched by their declared wire
 * name — the builder's serde form — and an undeclared member is refused.
 */
export function lowerVariantMembers(
  type: string,
  row: ExtEnumVariantRow,
  members: Record<string, unknown>,
  ctx: BridgeContext,
  lower: LowerFn,
  dropKeys: readonly string[] = [],
): Record<string, unknown> {
  const declared = new Set(row.fields.map((field) => field.wire));
  for (const key of Object.keys(members)) {
    if (dropKeys.includes(key)) continue;
    if (!declared.has(key)) {
      shapeError(`${type} variant "${row.wire}" has undeclared member "${key}"`);
    }
  }
  const out: Record<string, unknown> = { variant: row.wire };
  for (const field of row.fields) {
    if (!(field.wire in members)) continue;
    const raw = members[field.wire];
    if (raw === undefined) continue;
    if (raw === null && nullIsAbsent(field)) {
      out[field.wire] = null;
      continue;
    }
    out[field.wire] = lowerField(field, raw, ctx, lower, `${type}.${row.wire}`);
  }
  return out;
}

/** Lower one declared struct/enum member, honouring `Option` and `Vec`. */
export function lowerField(
  field: RootStructField,
  raw: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
  label: string,
): unknown {
  if (field.vec === true) {
    if (!Array.isArray(raw)) shapeError(`${label}.${field.wire}: a Vec member requires an array`);
    return raw.map((item) => {
      if (item === null && field.option) return null;
      return lower(field.type, item, ctx);
    });
  }
  return lower(field.type, raw, ctx);
}

/**
 * Lower one plain struct: every present member by its declared type, absent
 * members left absent (the adapter resolves the Rust default), an undeclared
 * member refused.
 */
export function lowerStructValue(
  type: string,
  table: StructTable,
  value: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError(`${type}: named-form value must be an object`);
  const declared = new Map(table.fields.map((field) => [field.wire, field]));
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    const field = declared.get(key);
    if (field === undefined) {
      shapeError(`${type} has undeclared field "${key}"`);
    }
    if (raw === undefined) continue;
    if (raw === null && nullIsAbsent(field)) {
      out[key] = null;
      continue;
    }
    out[key] = lowerField(field, raw, ctx, lower, type);
  }
  return out;
}

/** A plain external-tagging read: `{wire: payload}` or a unit wire string. */
function lowerExternal(
  type: string,
  table: ExtEnumTable,
  value: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
): unknown {
  if (typeof value === 'string') {
    const row = variantRow(type, value, table);
    if (!row.unit) shapeError(`${type} variant "${value}" carries a payload and cannot be a bare string`);
    return value;
  }
  if (!isPlainRecord(value)) shapeError(`${type}: named-form value must be the variant name or a single-key object`);
  const wire = singleOwnKey(value);
  if (wire === undefined) shapeError(`${type}: an externally tagged value must carry exactly one variant key`);
  const row = variantRow(type, wire, table);
  const payload = value[wire];
  if (row.unit) {
    if (payload !== null && payload !== undefined) shapeError(`${type} unit variant "${wire}" carries no payload`);
    return wire;
  }
  if (row.newtype === true) {
    const inner = row.fields[0];
    if (inner === undefined) refuse(`${type} newtype variant "${wire}" has no declared inner field`);
    return { variant: wire, [inner.wire]: lowerField(inner, payload, ctx, lower, `${type}.${wire}`) };
  }
  if (!isPlainRecord(payload)) shapeError(`${type} variant "${wire}" requires a member object`);
  return lowerVariantMembers(type, row, payload, ctx, lower);
}

/** A scalar `#[serde(untagged)]` enum: the payload alone, no tag. */
function lowerUntaggedScalar(
  type: string,
  table: ExtEnumTable,
  given: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
): unknown {
  const isFloat = isMigrationFloat(given);
  const value = isFloat ? given.value : given;
  const pick = (wire: string): ExtEnumVariantRow => {
    const row = table.variants.find((candidate) => candidate.wire === wire);
    if (row === undefined) shapeError(`${type} cannot represent a ${wire} value`);
    return row;
  };
  if (value === null) {
    const row = pick('Null');
    if (!row.unit) shapeError(`${type} Null variant carries a payload`);
    return row.wire;
  }
  let wire: string;
  if (typeof value === 'boolean') wire = 'Bool';
  else if (typeof value === 'string') wire = 'String';
  else if (typeof value === 'bigint') wire = 'Int';
  else if (typeof value === 'number') {
    // `NumDto` spells its float variant `F64`.
    const float = table.variants.some((row) => row.wire === 'Float') ? 'Float' : 'F64';
    wire = Number.isInteger(value) && !isFloat ? 'Int' : float;
  }
  else return shapeError(`${type}: an untagged scalar value cannot be a ${typeof value}`);
  const row = pick(wire);
  if (row.unit || row.newtype !== true) shapeError(`${type} ${wire} variant is not a newtype`);
  const inner = row.fields[0];
  if (inner === undefined) refuse(`${type} ${wire} variant has no declared inner field`);
  return { variant: row.wire, [inner.wire]: lowerField(inner, value, ctx, lower, `${type}.${wire}`) };
}

/** `AggregateField`: a path array (`Field`) or `null` (`All`). */
function lowerUntaggedPathOrNull(
  type: string,
  table: ExtEnumTable,
  value: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
): unknown {
  if (value === null) {
    const row = table.variants.find((candidate) => candidate.unit);
    if (row === undefined) refuse(`${type} declares no unit variant for null`);
    return row.wire;
  }
  if (!Array.isArray(value)) shapeError(`${type}: value must be a field path array or null`);
  const row = table.variants.find((candidate) => !candidate.unit && candidate.newtype === true);
  if (row === undefined) refuse(`${type} declares no newtype variant for a field path`);
  const inner = row.fields[0];
  if (inner === undefined) refuse(`${type} ${row.wire} variant has no declared inner field`);
  return { variant: row.wire, [inner.wire]: lowerField(inner, value, ctx, lower, `${type}.${row.wire}`) };
}

/** Untagged single-key struct variants (`GroupRef`, `ResourceRef`). */
function lowerUntaggedSingleKey(
  type: string,
  table: ExtEnumTable,
  value: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
): unknown {
  if (!isPlainRecord(value)) shapeError(`${type}: named-form value must be a single-key object`);
  const key = singleOwnKey(value);
  if (key === undefined) shapeError(`${type}: a single-key object is required`);
  const row = table.variants.find(
    (candidate) => !candidate.unit && candidate.fields.some((field) => field.wire === key),
  );
  if (row === undefined) shapeError(`${type} has no variant with a "${key}" member`);
  return lowerVariantMembers(type, row, value, ctx, lower);
}

/** An internally tagged enum: `{tag: wire, ...members}`. */
function lowerTagged(
  type: string,
  table: ExtEnumTable,
  tag: string,
  value: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
): unknown {
  if (!isPlainRecord(value)) shapeError(`${type}: named-form value must be an object`);
  const wire = value[tag];
  if (typeof wire !== 'string') shapeError(`${type}: named-form value must carry the "${tag}" tag as a string`);
  const row = variantRow(type, wire, table);
  if (row.unit) {
    const extra = Object.keys(value).filter((key) => key !== tag);
    if (extra.length > 0) shapeError(`${type} unit variant "${wire}" carries no members (got "${extra[0]}")`);
    return wire;
  }
  return lowerVariantMembers(type, row, value, ctx, lower, [tag]);
}

/** How a type name resolves in the dispatcher (the coverage unit). */
export type TypeClass =
  | 'handler'
  | 'terminal'
  | 'unit-enum'
  | 'newtype'
  | 'struct'
  | 'ext-enum'
  | 'adapter-passthrough'
  | 'unsupported';

/**
 * Classify one type name against the generated tables and the closed handler
 * map — the coverage predicate the bridge test drives over every generated
 * family, so a new type cannot be silently passed through.
 */
export function classifyType(type: string, handlers: Readonly<Record<string, TypeLowerer>>): TypeClass {
  if (handlers[type] !== undefined) return 'handler';
  if (TERMINAL_TAGS.has(type)) return 'terminal';
  if (Object.hasOwn(ENUMS, type)) return 'unit-enum';
  if (Object.hasOwn(NEWTYPES, type)) return 'newtype';
  if (Object.hasOwn(STRUCTS, type)) return 'struct';
  if (Object.hasOwn(EXT_ENUMS, type)) return 'ext-enum';
  if (Object.hasOwn(ADAPTER_OWNED, type)) {
    return ADAPTER_PASSTHROUGH.has(type) ? 'adapter-passthrough' : 'unsupported';
  }
  return 'unsupported';
}

/** The generated type names of every family (the coverage inventory). */
export function generatedTypeNames(): {
  readonly unitEnums: readonly string[];
  readonly extEnums: readonly string[];
  readonly newtypes: readonly string[];
  readonly structs: readonly string[];
  readonly adapters: readonly string[];
} {
  return {
    unitEnums: Object.keys(ENUMS),
    extEnums: Object.keys(EXT_ENUMS),
    newtypes: Object.keys(NEWTYPES),
    structs: Object.keys(STRUCTS),
    adapters: Object.keys(ADAPTER_OWNED),
  };
}

/**
 * Build the type dispatcher from a closed handler map. `handlers` owns the
 * types whose named form needs a translation; every other type resolves
 * through the generated tables, an explicit adapter passthrough, or a typed
 * refusal.
 */
export function createTypeLowering(handlers: Readonly<Record<string, TypeLowerer>>): LowerFn {
  const lower: LowerFn = (type, value, ctx = {}) => {
    if (value === undefined) {
      shapeError(`${type}: a required member cannot be undefined`);
    }
    const handler = handlers[type];
    if (handler !== undefined) return handler(value, ctx, lower);
    if (TERMINAL_TAGS.has(type)) return checkTerminal(type, value, type);
    const unit = unitEnumVariants(type);
    if (unit !== undefined) {
      if (typeof value !== 'string' || !unit.includes(value)) {
        shapeError(`${type}: "${String(value)}" is not one of ${unit.join(', ')}`);
      }
      return value;
    }
    if (Object.hasOwn(NEWTYPES, type)) {
      return lower(NEWTYPES[type] as string, value, ctx);
    }
    const struct = structTable(type);
    if (struct !== undefined) return lowerStructValue(type, struct, value, ctx, lower);
    const ext = extEnumTable(type);
    if (ext !== undefined) {
      const rule = EXT_ENUM_NAMED[type];
      if (rule === undefined) {
        if (!EXTERNAL_NAMED.has(type)) {
          refuse(`${type}: no named-form rule is registered for this generated enum`);
        }
        return lowerExternal(type, ext, value, ctx, lower);
      }
      switch (rule.kind) {
        case 'tagged':
          return lowerTagged(type, ext, rule.tag, value, ctx, lower);
        case 'untagged-scalar':
          return lowerUntaggedScalar(type, ext, value, ctx, lower);
        case 'untagged-path-or-null':
          return lowerUntaggedPathOrNull(type, ext, value, ctx, lower);
        default:
          return lowerUntaggedSingleKey(type, ext, value, ctx, lower);
      }
    }
    if (Object.hasOwn(ADAPTER_OWNED, type)) {
      if (!ADAPTER_PASSTHROUGH.has(type)) {
        refuse(`${type}: adapter-owned type has no bridge handler`);
      }
      return value;
    }
    return refuse(`${type}: type is not in the wire dictionary slice`);
  };
  return lower;
}
