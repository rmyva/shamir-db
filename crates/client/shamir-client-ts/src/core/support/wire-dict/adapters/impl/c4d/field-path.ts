/**
 * Field-path lowering of the numeric dial bridge (task #2210, chunk 1).
 *
 * Lowers the builders' field-name spellings (`"age"`, `["a", "b"]`) through
 * the per-repo dictionary scope into numeric FieldIds, and maps the
 * field-path-bearing structs/enums (`SelectItem`, `GroupBy`, `OrderByItem`,
 * returning fields, schema DTOs, `ReadQuery`, `CallOp`) onto the numeric
 * named forms the root codecs write.
 */

import { isMigrationFloat } from '../../../../../builders/admin/schema-migration/model/float.js';
import { isExpression } from '../../../../../builders/read/expression.js';
import { DictionaryFieldError } from '../../../../dictionary/dictionary-cache.js';
import { shapeReadQuery } from '../../../../dictionary/numeric/select-slots.js';
import { WireStrictError } from '../../../primitives/errors.js';
import type { RootStructField } from '../../../root/common.js';
import {
  BridgeUnsupportedError,
  extEnumTable,
  isPlainRecord,
  lowerStructValue,
  lowerVariantMembers,
  requirePlainObject,
  structTable,
  type BridgeContext,
  type BridgeDictionary,
  type ExtEnumVariantRow,
  type LowerFn,
  type TypeLowerer,
} from './bridge/lower-schema.js';

function shapeError(message: string): never {
  throw new WireStrictError('invalid-shape', message);
}

/** The dictionary scope of one repo: the per-repo map first, then the
 * single default scope when it matches the repo. */
export function dictionaryFor(ctx: BridgeContext, repo: string): BridgeDictionary | undefined {
  const mapped = ctx.dictionaries?.get(repo);
  if (mapped !== undefined) return mapped;
  if (ctx.dictionary !== undefined && ctx.dictionary.repo() === repo) return ctx.dictionary;
  return undefined;
}

/** The context bound to the repository of the operation being lowered. */
export function withRepository(ctx: BridgeContext, repo: string | undefined): BridgeContext {
  if (repo === undefined) return ctx;
  return { ...ctx, repository: repo };
}

/** The dictionary scope active for the operation being lowered. */
export function activeDictionary(ctx: BridgeContext): BridgeDictionary | undefined {
  if (ctx.repository !== undefined) return dictionaryFor(ctx, ctx.repository);
  return ctx.dictionary;
}

/** Resolve field spellings through one scope; a miss applies ONE touch and
 * retries ONCE, a second miss propagates `DictionaryFieldError`. */
export function resolveFieldNames(dictionary: BridgeDictionary, names: readonly string[]): bigint[] {
  const lowerOnce = (): bigint[] => names.map((name) => {
    const id = dictionary.field(name);
    if (id === undefined) throw new DictionaryFieldError(name);
    return id;
  });
  try {
    return lowerOnce();
  } catch (error) {
    if (!(error instanceof DictionaryFieldError)) throw error;
    const missing: string[] = [];
    const seen = new Set<string>();
    for (const name of names) {
      if (dictionary.field(name) !== undefined || seen.has(name)) continue;
      seen.add(name);
      missing.push(name);
    }
    if (!seen.has(error.field) && dictionary.field(error.field) === undefined) {
      missing.push(error.field);
    }
    dictionary.touch(missing);
    return lowerOnce();
  }
}

/** Lower one `IdPath`/`FieldTarget` value: field names through the active
 * dictionary, or already-numeric field ids. */
export function lowerIdPathValue(
  raw: unknown,
  ctx: BridgeContext,
  label: string,
  allowBareString = false,
): unknown {
  let segments: unknown[];
  if (typeof raw === 'string') {
    if (!allowBareString) shapeError(`${label}: a field path must be a nonempty array of field names or field ids`);
    segments = [raw];
  } else if (Array.isArray(raw)) {
    if (raw.length === 0) shapeError(`${label}: a field path cannot be empty`);
    segments = raw;
  } else {
    shapeError(`${label}: a field path must be a nonempty array of field names or field ids`);
  }
  if (segments.every((segment) => typeof segment === 'string')) {
    const names = segments as string[];
    const dictionary = activeDictionary(ctx);
    if (dictionary === undefined) {
      if (ctx.dictionary !== undefined || (ctx.dictionaries !== undefined && ctx.dictionaries.size > 0)) {
        throw new DictionaryFieldError(names[0] as string);
      }
      return [...names];
    }
    return resolveFieldNames(dictionary, names);
  }
  if (segments.every((segment) => typeof segment === 'number' || typeof segment === 'bigint')) {
    return segments.map((segment) => {
      if (typeof segment === 'number') {
        if (!Number.isSafeInteger(segment) || segment <= 0) {
          shapeError(`${label}: field ids must be positive safe integers or positive bigints`);
        }
        return BigInt(segment);
      }
      if (typeof segment === 'bigint') {
        if (segment <= 0n || segment > 0xffff_ffff_ffff_ffffn) {
          shapeError(`${label}: field ids must be positive safe integers or positive bigints`);
        }
        return segment;
      }
      return shapeError(`${label}: a field path cannot mix field names and field ids`);
    });
  }
  shapeError(`${label}: a field path cannot mix field names and field ids`);
}

/** Lower one field target: a path, or the tagged `{output}` / `{identity}`
 * target in the requested named form. */
export function lowerFieldTargetValue(
  raw: unknown,
  ctx: BridgeContext,
  label: string,
  form: 'filter' | 'named',
): unknown {
  if (typeof raw === 'string' || Array.isArray(raw)) {
    return lowerIdPathValue(raw, ctx, label, true);
  }
  if (!isPlainRecord(raw)) {
    shapeError(`${label}: a field target must be a field path or a tagged target object`);
  }
  const keys = Object.keys(raw);
  if (keys.length !== 1) shapeError(`${label}: a field target object must carry exactly one key`);
  const key = keys[0] as string;
  if (form === 'filter') {
    if (key === '0' || key === '1') return raw;
    if (key === 'output') return { '0': raw[key] };
    if (key === 'identity' && raw[key] === true) return { '1': null };
    shapeError(`${label}: invalid field target`);
  }
  if (key === 'output' || (key === 'identity' && raw[key] === true)) return raw;
  if (key === '0') return { output: raw[key] };
  if (key === '1') return { identity: true };
  return shapeError(`${label}: invalid field target`);
}

const BRIDGE_FIELD_TARGET = 'bridge:FieldTarget';
const BRIDGE_ID_PATH = 'bridge:IdPath';
const BRIDGE_SINGLE_FIELD_PATH = 'bridge:SingleFieldPath';
const BRIDGE_RETURNING_FIELDS = 'bridge:ReturningFields';

/** Lower one single-segment field path (a bare string or a one-element path). */
function lowerSingleFieldPath(value: unknown, ctx: BridgeContext, label: string): unknown {
  if (typeof value !== 'string' && !Array.isArray(value)) {
    shapeError(`${label}: a single field path must be a field name or an array`);
  }
  const lowered = lowerIdPathValue(value, ctx, label, true);
  if (!Array.isArray(lowered) || lowered.length !== 1) {
    shapeError(`${label}: a single field path must carry exactly one segment`);
  }
  return lowered;
}

/** Lower a RETURNING field list: single-segment paths or identity targets. */
function lowerReturningFields(value: unknown, ctx: BridgeContext, label: string): unknown {
  if (!Array.isArray(value)) shapeError(`${label}: returning fields must be an array`);
  const dictionary = activeDictionary(ctx);
  return value.map((item) => {
    if (typeof item === 'string') {
      if (dictionary === undefined) {
        if (ctx.dictionary !== undefined || (ctx.dictionaries !== undefined && ctx.dictionaries.size > 0)) {
          throw new DictionaryFieldError(item);
        }
        return item;
      }
      return resolveFieldNames(dictionary, [item]);
    }
    if (Array.isArray(item)) {
      const lowered = lowerIdPathValue(item, ctx, label, false);
      if (!Array.isArray(lowered) || lowered.length !== 1) {
        shapeError(`${label}: returning fields accept only one-segment field paths`);
      }
      return lowered;
    }
    if (isPlainRecord(item)) {
      const keys = Object.keys(item);
      if (keys.length === 1
        && (keys[0] === '1' || (keys[0] === 'identity' && item['identity'] === true))) {
        return { identity: true };
      }
    }
    return shapeError(`${label}: returning fields accept only one-segment field paths or { identity: true }`);
  });
}

/** Lower one internally tagged enum whose `path` member is a FieldTarget. */
function lowerTaggedFieldPath(
  type: string,
  tag: string,
  tableType: string,
  value: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
): unknown {
  const table = extEnumTable(tableType);
  if (table === undefined) throw new BridgeUnsupportedError(`${tableType} has no generated ext enum table`);
  if (!isPlainRecord(value)) shapeError(`${type}: named-form value must be an object`);
  const wire = value[tag];
  if (typeof wire !== 'string') shapeError(`${type}: named-form value must carry the "${tag}" tag as a string`);
  const row = table.variants.find((candidate) => candidate.wire === wire);
  if (row === undefined) {
    shapeError(`${type} has no variant "${wire}" (variants: ${table.variants.map((v) => v.wire).join(', ')})`);
  }
  if (row.unit) {
    const extra = Object.keys(value).filter((key) => key !== tag);
    if (extra.length > 0) shapeError(`${type} unit variant "${wire}" carries no members (got "${extra[0]}")`);
    return wire;
  }
  const rowWithPathField: ExtEnumVariantRow = {
    ...row,
    // A select `alias` is the numeric output slot, not the generated `string`.
    fields: row.fields.map((field) => field.wire === 'path'
      ? { ...field, type: BRIDGE_FIELD_TARGET }
      : field.wire === 'alias' && typeof value['alias'] !== 'string' ? { ...field, type: 'u64' } : field),
  };
  return lowerVariantMembers(type, rowWithPathField, value, ctx, lower, [tag]);
}

function lowerAggregateField(value: unknown, ctx: BridgeContext): unknown {
  const table = extEnumTable('AggregateField');
  if (table === undefined) throw new BridgeUnsupportedError('AggregateField has no generated ext enum table');
  if (value === null) return 'All';
  const row = table.variants.find((candidate) => candidate.wire === 'Field');
  if (row === undefined) throw new BridgeUnsupportedError('AggregateField has no Field variant');
  const inner = row.fields[0];
  if (inner === undefined) throw new BridgeUnsupportedError('AggregateField.Field has no inner field');
  return { variant: 'Field', [inner.wire]: lowerIdPathValue(value, ctx, 'AggregateField.Field', true) };
}

function lowerGroupBy(value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  const table = structTable('GroupBy');
  if (table === undefined) throw new BridgeUnsupportedError('GroupBy has no generated struct table');
  const fields: readonly RootStructField[] = [
    ...table.fields.map((field) => field.wire === 'fields' ? { ...field, type: BRIDGE_ID_PATH } : field),
    { index: 2, wire: 'output_slots', type: 'u64-array', option: false, serde: [] },
  ];
  return lowerStructValue('GroupBy', { ...table, fields }, value, ctx, lower);
}

function lowerOrderByItem(value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  const table = structTable('OrderByItem');
  if (table === undefined) throw new BridgeUnsupportedError('OrderByItem has no generated struct table');
  const fields = table.fields.map((field) => field.wire === 'field'
    ? { ...field, type: BRIDGE_FIELD_TARGET }
    : field);
  return lowerStructValue('OrderByItem', { ...table, fields }, value, ctx, lower);
}

function lowerReturningSelect(type: string, value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  const table = structTable(type);
  if (table === undefined) throw new BridgeUnsupportedError(`${type} has no generated struct table`);
  const fields = table.fields.map((field) => field.wire === 'fields'
    ? { ...field, type: BRIDGE_RETURNING_FIELDS }
    : field);
  return lowerStructValue(type, { ...table, fields }, value, ctx, lower);
}

function lowerMappedMember(
  type: string,
  wire: string,
  targetType: string,
  value: unknown,
  ctx: BridgeContext,
  lower: LowerFn,
): unknown {
  const table = structTable(type);
  if (table === undefined) throw new BridgeUnsupportedError(`${type} has no generated struct table`);
  const fields = table.fields.map((field) => field.wire === wire
    ? { ...field, type: targetType }
    : field);
  return lowerStructValue(type, { ...table, fields }, value, ctx, lower);
}

const FIELD_RULE_KEYS: ReadonlySet<string> = new Set([
  'path', 'type', 'keyset_safe', 'required', 'nullable', 'unsigned', 'min', 'max',
  'len', 'max_len', 'min_len', 'one_of', 'default', 'array_of', 'scalar', 'format',
  'compare', 'foreign_key', 'unique', 'auto_now', 'auto_now_add',
]);

/** A literal `DVal` (`one_of`): a map in it is keyed by field ids at every depth. */
function lowerLiteral(value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  if (Array.isArray(value)) return value.map((item) => lowerLiteral(item, ctx, lower));
  if (!isPlainRecord(value) || isMigrationFloat(value)) return lower('DVal', value, ctx);
  requirePlainObject(value, 'FieldRuleDto.one_of');
  const names = Object.keys(value);
  const dictionary = activeDictionary(ctx);
  if (dictionary === undefined) {
    if (ctx.dictionary !== undefined || (ctx.dictionaries !== undefined && ctx.dictionaries.size > 0)) {
      throw new DictionaryFieldError(names[0] ?? '');
    }
    // The harness lowering has no dictionary: the encoder refuses the names.
    return lower('DVal', value, ctx);
  }
  const ids = resolveFieldNames(dictionary, names);
  return {
    entries: names.map((name, index) => ({ key: ids[index]!, value: lowerLiteral(value[name], ctx, lower) })),
  };
}

function lowerFieldRuleDto(value: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(value)) shapeError('FieldRuleDto: named-form value must be an object');
  const out: Record<string, unknown> = {};
  for (const [key, raw] of Object.entries(value)) {
    if (!FIELD_RULE_KEYS.has(key)) shapeError(`FieldRuleDto has undeclared member "${key}"`);
    if (raw === undefined) continue;
    switch (key) {
      case 'path':
        out[key] = lowerIdPathValue(raw, ctx, 'FieldRuleDto.path', false);
        break;
      case 'min':
      case 'max':
        out[key] = raw === null ? null : lower('NumDto', raw, ctx);
        break;
      case 'compare':
        out[key] = raw === null ? null : lower('CompareDto', raw, ctx);
        break;
      case 'foreign_key':
        out[key] = raw === null ? null : lower('ForeignKeyDto', raw, ctx);
        break;
      case 'default':
        // Null is a default, too; a rule without one lacks the member.
        if (isPlainRecord(raw) && !isMigrationFloat(raw) && !isExpression(raw)) {
          requirePlainObject(raw, 'FieldRuleDto.default');
          throw new BridgeUnsupportedError(
            'literal document defaults are not supported by the TypeScript/Node named form; the wire has no named document form',
          );
        }
        out[key] = lower('FilterValue', raw, ctx);
        break;
      case 'one_of':
        if (raw === null) out[key] = null;
        else if (!Array.isArray(raw)) shapeError('FieldRuleDto.one_of requires an array of DVal literals');
        else out[key] = raw.map((item) => lowerLiteral(item, ctx, lower));
        break;
      default:
        out[key] = raw;
    }
  }
  return out;
}

function lowerReadQuery(value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  const table = structTable('ReadQuery');
  if (table === undefined) throw new BridgeUnsupportedError('ReadQuery has no generated struct table');
  let repo: string | undefined;
  if (isPlainRecord(value)) {
    const from = value['from'];
    if (typeof from === 'string') repo = 'main';
    else if (Array.isArray(from) && typeof from[0] === 'string') repo = from[0];
    else if (isPlainRecord(from) && typeof from['repo'] === 'string') repo = from['repo'];
  }
  const shaped = isPlainRecord(value) ? shapeReadQuery(value).query : value;
  return lowerStructValue('ReadQuery', table, shaped, withRepository(ctx, repo), lower);
}

function lowerCallOp(value: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  const table = structTable('CallOp');
  if (table === undefined) throw new BridgeUnsupportedError('CallOp has no generated struct table');
  let repo: string | undefined;
  if (isPlainRecord(value)) {
    repo = typeof value['repo'] === 'string' ? value['repo'] : 'main';
  }
  return lowerStructValue('CallOp', table, value, withRepository(ctx, repo), lower);
}

/** The field-path handlers of the numeric dial bridge. */
export const FIELD_PATH_HANDLERS: Readonly<Record<string, TypeLowerer>> = Object.freeze({
  [BRIDGE_FIELD_TARGET]: (value, ctx) => lowerFieldTargetValue(value, ctx, 'FieldTarget', 'named'),
  [BRIDGE_ID_PATH]: (value, ctx) => lowerIdPathValue(value, ctx, 'IdPath', false),
  [BRIDGE_SINGLE_FIELD_PATH]: (value, ctx) => lowerSingleFieldPath(value, ctx, 'SingleFieldPath'),
  [BRIDGE_RETURNING_FIELDS]: (value, ctx) => lowerReturningFields(value, ctx, 'ReturningFields'),
  SelectItem: (value, ctx, lower) => lowerTaggedFieldPath('SelectItem', 'type', 'SelectItem', value, ctx, lower),
  SelectExpr: (value, ctx, lower) => lowerTaggedFieldPath('SelectExpr', 'op', 'SelectExpr', value, ctx, lower),
  AggregateField: (value, ctx) => lowerAggregateField(value, ctx),
  GroupBy: (value, ctx, lower) => lowerGroupBy(value, ctx, lower),
  OrderByItem: (value, ctx, lower) => lowerOrderByItem(value, ctx, lower),
  InsertSelect: (value, ctx, lower) => lowerReturningSelect('InsertSelect', value, ctx, lower),
  DeleteSelect: (value, ctx, lower) => lowerReturningSelect('DeleteSelect', value, ctx, lower),
  UpdateSelect: (value, ctx, lower) => lowerReturningSelect('UpdateSelect', value, ctx, lower),
  InsertConflict: (value, ctx, lower) => lowerMappedMember('InsertConflict', 'target', BRIDGE_ID_PATH, value, ctx, lower),
  CompareDto: (value, ctx, lower) => lowerMappedMember('CompareDto', 'other', BRIDGE_ID_PATH, value, ctx, lower),
  ForeignKeyDto: (value, ctx, lower) =>
    lowerMappedMember('ForeignKeyDto', 'ref_field', BRIDGE_SINGLE_FIELD_PATH, value, ctx, lower),
  RemoveSchemaRuleOp: (value, ctx, lower) =>
    lowerMappedMember('RemoveSchemaRuleOp', 'path', BRIDGE_ID_PATH, value, ctx, lower),
  FieldRuleDto: (value, ctx, lower) => lowerFieldRuleDto(value, ctx, lower),
  ReadQuery: (value, ctx, lower) => lowerReadQuery(value, ctx, lower),
  CallOp: (value, ctx, lower) => lowerCallOp(value, ctx, lower),
});
