/**
 * The Filter / FilterValue lowering of the numeric dial bridge (lane A2).
 *
 * Input: the public builders' serde forms (`builders/read/filter.ts`,
 * `types/read/filter.ts`):
 * - a `Filter` is INTERNALLY tagged by its Rust `op` key
 *   (`{op:"eq",field:["age"],value:1}`, `{op:"and",filters:[…]}`,
 *   `{op:"vector_similarity",field:[…],query:[…],k:10}`);
 * - a `FilterValue` is UNTAGGED: a bare scalar/array/Uint8Array, or one of
 *   the `$`-sentinel objects (`{$ref}`, `{$query,path}`, `{$fn}`, `{$expr}`,
 *   `{$cond}`, `{$param}`).
 *
 * Output: the adapters' discriminated objects
 * (`adapters/impl/c4e/filter.ts`, `filter-value.ts`):
 * - `Filter` → `{variant:"eq", field:[…], value:{variant:"Int", value:1}}`;
 * - `FilterValue` → `{variant:"Null"}`, `{variant:"Int", value}`,
 *   `{variant:"FieldRef", path}`, `{variant:"QueryRef", alias, path}`,
 *   `{variant:"FnCall", call}`, `{variant:"Expr", expr:{op,args}}`,
 *   `{variant:"Cond", cond:{if,then,else}}`, `{variant:"Param", name}`.
 *
 * Both directions of the adapters are untouched: this module only maps the
 * named FORM. Every member is lowered by its declared type; an unknown
 * variant or member is a typed refusal.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { BridgeUnsupportedError } from './lower-schema.js';
import { baseAlias } from './lower-batch.js';
import { isPlainRecord, type BridgeContext, type LowerFn, type TypeLowerer } from './lower-schema.js';

/** The `$`-sentinel keys of an untagged `FilterValue` object. */
const SENTINELS = ['$ref', '$query', '$fn', '$expr', '$cond', '$param'] as const;

type Sentinel = (typeof SENTINELS)[number];

function shapeError(message: string): never {
  throw new WireStrictError('invalid-shape', `FilterValue: ${message}`);
}

/** The `FieldPath` wire form: a path array, a bare string accepted. */
function fieldPath(raw: unknown, label: string): string[] {
  if (typeof raw === 'string') return [raw];
  if (!Array.isArray(raw) || raw.some((item) => typeof item !== 'string')) {
    shapeError(`${label} requires a field path array of strings`);
  }
  return raw as string[];
}

/** One untagged `FilterValue`: the scalar/array or a single sentinel object. */
function lowerFilterValue(raw: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  if (raw === null || raw === undefined) return { variant: 'Null' };
  if (typeof raw === 'boolean') return { variant: 'Bool', value: raw };
  if (typeof raw === 'number') {
    if (!Number.isFinite(raw)) shapeError('a non-finite number is not a filter literal');
    if (!Number.isInteger(raw)) return { variant: 'Float', value: raw };
    if (!Number.isSafeInteger(raw)) {
      shapeError('an integer beyond the safe range must be passed as bigint (an i64 literal keeps its exact value)');
    }
    return { variant: 'Int', value: raw };
  }
  if (typeof raw === 'bigint') return { variant: 'Int', value: raw };
  if (typeof raw === 'string') return { variant: 'String', value: raw };
  if (raw instanceof Uint8Array) return { variant: 'Binary', value: raw };
  if (Array.isArray(raw)) {
    return { variant: 'Array', value: raw.map((item) => lowerFilterValue(item, ctx, lower)) };
  }
  if (!isPlainRecord(raw)) shapeError(`a ${typeof raw} is not a filter literal`);
  const present = SENTINELS.filter((key) => Object.hasOwn(raw, key));
  if (present.length !== 1) {
    shapeError(`an object literal must carry exactly one of ${SENTINELS.join(', ')} (got ${present.length === 0 ? 'none' : present.join(', ')})`);
  }
  const sentinel = present[0] as Sentinel;
  const extra = Object.keys(raw).filter((key) => key !== sentinel && key !== 'path');
  if (extra.length > 0) shapeError(`"${sentinel}" carries no member "${extra[0]}"`);
  const body = raw[sentinel];
  switch (sentinel) {
    case '$ref':
      return { variant: 'FieldRef', path: fieldPath(body, '$ref') };
    case '$query': {
      if (typeof body !== 'string') shapeError('$query requires the alias string');
      const alias = baseAlias(body);
      const path = raw['path'];
      if (path !== undefined && typeof path !== 'string') shapeError('$query path must be a string');
      // The wire QueryRef carries the NUMERIC OpSlot (`RefStep {0: op u64}`):
      // outside a batch request (no alias assignment) the bare string alias
      // cannot become a slot and is refused, never guessed.
      const slot = ctx.aliasSlots?.get(alias);
      if (slot === undefined) shapeError(`$query references the unknown alias "${alias}"`);
      if (path !== undefined) {
        throw new BridgeUnsupportedError('$query path needs a field-id resolver: the wire NavStep field member is a numeric field id');
      }
      return { variant: 'QueryRef', op: Number(slot), steps: [] };
    }
    case '$param': {
      if (typeof body !== 'string') shapeError('$param requires the parameter name');
      // The wire Param carries the NUMERIC BindingSlot (TMap<BindingSlot,
      // FilterValue>): an unbound `$param` name is refused, never guessed.
      const slot = ctx.bindingSlots?.get(baseAlias(body));
      if (slot === undefined) shapeError(`$param references the unbound binding "${body}"`);
      return { variant: 'Param', slot: Number(slot) };
    }
    case '$fn': {
      if (typeof body === 'string') return { variant: 'FnCall', call: body };
      if (!isPlainRecord(body)) shapeError('$fn requires the function name or a {name,args} object');
      const name = body['name'];
      if (typeof name !== 'string') shapeError('$fn requires a string "name"');
      const args = body['args'];
      if (args !== undefined && !Array.isArray(args)) shapeError('$fn "args" must be an array');
      return {
        variant: 'FnCall',
        call: {
          variant: 'Complex',
          name,
          args: (args ?? []).map((item) => lowerFilterValue(item, ctx, lower)),
        },
      };
    }
    case '$expr': {
      if (!isPlainRecord(body)) shapeError('$expr requires an {op,args} object');
      const op = body['op'];
      if (typeof op !== 'string') shapeError('$expr requires a string "op"');
      const args = body['args'];
      if (!Array.isArray(args)) shapeError('$expr requires an "args" array');
      return {
        variant: 'Expr',
        expr: { op, args: args.map((item) => lowerFilterValue(item, ctx, lower)) },
      };
    }
    default: {
      if (!isPlainRecord(body)) shapeError('$cond requires an {if,then,else} object');
      if (!('if' in body) || !('then' in body) || !('else' in body)) {
        shapeError('$cond requires the "if", "then" and "else" members');
      }
      return {
        variant: 'Cond',
        cond: {
          if: lowerFilter(body['if'], ctx, lower),
          then: lowerFilterValue(body['then'], ctx, lower),
          else: lowerFilterValue(body['else'], ctx, lower),
        },
      };
    }
  }
}

/** Member kinds of one internally tagged `Filter` variant. */
type MemberKind =
  | 'field'
  | 'value'
  | 'values'
  | 'filters'
  | 'filter'
  | 'from'
  | 'to'
  | 'left'
  | 'right'
  | 'pattern'
  | 'query-string'
  | 'query-floats'
  | 'mode'
  | 'limit'
  | 'expr_op'
  | 'expr_args'
  | 'cmp-string'
  | 'cmp-enum'
  | 'k'
  | 'ef_search'
  | 'oversample';

/** The closed member table of the 27 `Filter` variants (declaration names). */
const FILTER_MEMBERS: Readonly<Record<string, readonly (readonly [string, MemberKind])[]>> = Object.freeze({
  eq: [['field', 'field'], ['value', 'value']],
  ne: [['field', 'field'], ['value', 'value']],
  gt: [['field', 'field'], ['value', 'value']],
  gte: [['field', 'field'], ['value', 'value']],
  lt: [['field', 'field'], ['value', 'value']],
  lte: [['field', 'field'], ['value', 'value']],
  like: [['field', 'field'], ['pattern', 'pattern']],
  i_like: [['field', 'field'], ['pattern', 'pattern']],
  regex: [['field', 'field'], ['pattern', 'pattern']],
  is_null: [['field', 'field']],
  is_not_null: [['field', 'field']],
  in: [['field', 'field'], ['values', 'values']],
  not_in: [['field', 'field'], ['values', 'values']],
  contains: [['field', 'field'], ['value', 'value']],
  contains_any: [['field', 'field'], ['values', 'values']],
  contains_all: [['field', 'field'], ['values', 'values']],
  between: [['field', 'field'], ['from', 'from'], ['to', 'to']],
  exists: [['field', 'field']],
  not_exists: [['field', 'field']],
  and: [['filters', 'filters']],
  or: [['filters', 'filters']],
  not: [['filter', 'filter']],
  // `Filter::FieldEq` is renamed `field` on the wire; the payload keeps its
  // own member names.
  field: [['field', 'field'], ['value', 'value']],
  value_compare: [['left', 'left'], ['cmp', 'cmp-enum'], ['right', 'right']],
  fts: [['field', 'field'], ['query', 'query-string'], ['mode', 'mode'], ['limit', 'limit']],
  vector_similarity: [
    ['field', 'field'], ['query', 'query-floats'], ['k', 'k'],
    ['ef_search', 'ef_search'], ['oversample', 'oversample'],
  ],
  computed: [
    ['expr_op', 'expr_op'], ['field', 'field'], ['expr_args', 'expr_args'],
    ['cmp', 'cmp-string'], ['value', 'value'],
  ],
});

/** The declaration names of the 27 `Filter` variants (order of `filter.ts`). */
export const FILTER_VARIANTS: readonly string[] = Object.freeze(Object.keys(FILTER_MEMBERS));

function lowerMember(kind: MemberKind, raw: unknown, ctx: BridgeContext, lower: LowerFn): unknown {
  switch (kind) {
    case 'field':
      return fieldPath(raw, 'Filter.field');
    case 'value':
    case 'from':
    case 'to':
    case 'left':
    case 'right':
      return lowerFilterValue(raw, ctx, lower);
    case 'values':
    case 'expr_args':
      if (!Array.isArray(raw)) shapeError(`a ${kind} member requires an array`);
      return raw.map((item) => lowerFilterValue(item, ctx, lower));
    case 'filters':
      if (!Array.isArray(raw)) shapeError('an "filters" member requires an array');
      return raw.map((item) => lowerFilter(item, ctx, lower));
    case 'filter':
      return lowerFilter(raw, ctx, lower);
    case 'pattern':
    case 'query-string':
    case 'expr_op':
    case 'cmp-string':
    case 'mode':
      if (typeof raw !== 'string') shapeError(`a ${kind} member requires a string`);
      return raw;
    case 'cmp-enum':
      return lower('ValueCompareOp', raw, ctx);
    case 'query-floats':
      if (!Array.isArray(raw) || raw.some((item) => typeof item !== 'number')) {
        shapeError('a vector_similarity "query" member requires an array of numbers');
      }
      return raw;
    case 'limit':
    case 'k':
    case 'ef_search':
    case 'oversample':
      if (raw === null || raw === undefined) return null;
      if (typeof raw !== 'number' && typeof raw !== 'bigint') {
        shapeError(`a ${kind} member requires an integer`);
      }
      return raw;
    default:
      shapeError(`unknown filter member kind ${String(kind)}`);
  }
}

/** Lower one internally tagged `Filter` into the adapter's variant object. */
function lowerFilter(raw: unknown, ctx: BridgeContext, lower: LowerFn): Record<string, unknown> {
  if (!isPlainRecord(raw)) {
    shapeError('Filter requires a discriminated object with a string "op"');
  }
  const op = raw['op'];
  if (typeof op !== 'string') {
    shapeError('Filter requires a discriminated object with a string "op"');
  }
  const members = FILTER_MEMBERS[op];
  if (members === undefined) {
    shapeError(`Filter has no variant "${op}" (variants: ${FILTER_VARIANTS.join(', ')})`);
  }
  const declared = new Set(members.map(([wire]) => wire));
  for (const key of Object.keys(raw)) {
    if (key === 'op') continue;
    if (!declared.has(key)) shapeError(`Filter variant "${op}" has undeclared member "${key}"`);
  }
  const out: Record<string, unknown> = { variant: op };
  for (const [wire, kind] of members) {
    if (!(wire in raw)) continue;
    const value = raw[wire];
    if (value === undefined) continue;
    out[wire] = lowerMember(kind, value, ctx, lower);
  }
  return out;
}

/** The two handler rows this module owns. */
export const FILTER_HANDLERS: Readonly<Record<string, TypeLowerer>> = Object.freeze({
  Filter: (value, ctx, lower) => lowerFilter(value, ctx, lower),
  FilterValue: (value, ctx, lower) => lowerFilterValue(value, ctx, lower),
});
