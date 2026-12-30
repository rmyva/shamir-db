/** What may stand where in a named request (sections 3 to 5 of `NAMED_FORM.md`). */

export type Place =
  /** Members of the request language, or one of its scalars: every number is an unsigned integer. */
  | 'form'
  /** The `id` of a batch. */
  | 'id'
  /** An object keyed by aliases; its values are operations. */
  | 'aliases'
  /** One operation of a batch with what stands beside it. */
  | 'operation'
  /** An object keyed by bindings; its values are expressions. */
  | 'bindings'
  /** The name of a binding. */
  | 'binding'
  /** Names of fields: one, a path, or a list of paths. */
  | 'names'
  /** A condition, or a list of them. */
  | 'filter'
  /** A literal or an expression. */
  | 'expression'
  /** A list of literals and expressions. */
  | 'expressions'
  /** A scalar that is no expression. */
  | 'constant'
  /** A member whose type is a float, or a list of floats. */
  | 'float'
  /** Data of a written record; an expression may stand in it. */
  | 'written'
  /** The same of a new record, whose fields may not have the name of an expression. */
  | 'inserted'
  /** The new records, and the key of an upsert: nothing may be missing in them. */
  | 'rows'
  | 'key'
  /** Only data. */
  | 'data';

type Members = Readonly<Record<string, unknown>>;

/** Whether the data of a record stands at `place`. */
export function isRecord(place: Place): boolean {
  return keepsMissing(place) || place === 'key';
}

/** Whether a field left `undefined` is null, as the client stores it. */
export function keepsMissing(place: Place): boolean {
  return place === 'written' || place === 'inserted';
}

/** Whether a value of the caller stands at `place`, not a member of the language. */
export function isValue(place: Place): boolean {
  return isRecord(place) || place === 'data' || place === 'constant' || place === 'expression';
}

/** Members that mean the same wherever they stand outside of a condition. */
const MEMBERS: Readonly<Record<string, Place>> = {
  queries: 'aliases',
  bind: 'bindings',
  bind_row: 'binding',
  where: 'filter',
  having: 'filter',
  when: 'filter',
  filter: 'filter',
  if: 'filter',
  over: 'expression',
  input: 'expression',
  default: 'expression',
  then: 'expression',
  else: 'expression',
  args: 'expressions',
  params: 'expressions',
  one_of: 'data',
  functional_args: 'data',
  min: 'constant',
  max: 'constant',
  field: 'names',
  fields: 'names',
  include: 'names',
  other: 'names',
  path: 'names',
  ref_field: 'names',
  target: 'names',
};

/** Members of a condition; the others are scalars. */
const FILTER_MEMBERS: Readonly<Record<string, Place>> = {
  field: 'names',
  value: 'expression',
  from: 'expression',
  to: 'expression',
  left: 'expression',
  right: 'expression',
  values: 'expressions',
  expr_args: 'expressions',
  filter: 'filter',
  filters: 'filter',
  oversample: 'float',
};

/** Values no operation can do without. */
const REQUIRED: ReadonlySet<string> = new Set(['key', 'value', 'values', 'set', 'over', 'if', 'then', 'else']);

const REQUIRED_IN_FILTER: ReadonlySet<string> = new Set([
  'field', 'value', 'values', 'from', 'to', 'left', 'right', 'filter', 'filters', 'pattern', 'query',
]);

/**
 * Whether a member of an object at `place` is left out when it is `undefined`.
 * Where it is not, a missing value would change what the operation does.
 */
export function isOptional(place: Place, member: string): boolean {
  switch (place) {
    case 'filter':
      return !REQUIRED_IN_FILTER.has(member);
    // Here the caller names the members.
    case 'aliases':
    case 'bindings':
    case 'data':
      return false;
    default:
      return !REQUIRED.has(member) && !member.startsWith('$');
  }
}

function memberPlace(owner: Members, member: string): Place {
  if ('insert_into' in owner && member === 'values') return 'rows';
  if ('update' in owner) {
    if (member === 'set') return 'written';
  } else if ('set' in owner && (member === 'key' || member === 'value')) {
    return member === 'key' ? 'key' : 'written';
  }
  if (owner['mode'] === 'After' && member === 'key') return 'data';
  if (owner['op'] === 'literal' && member === 'value') return 'constant';
  if ('queries' in owner && member === 'id') return 'id';
  return Object.hasOwn(MEMBERS, member) ? MEMBERS[member]! : 'form';
}

function filterPlace(owner: Members, member: string): Place {
  // `query` of a full-text search is a text.
  if (member === 'query' && owner['op'] === 'vector_similarity') return 'float';
  return Object.hasOwn(FILTER_MEMBERS, member) ? FILTER_MEMBERS[member]! : 'form';
}

/** The place of `owner[member]`, when `owner` stands at `place`. */
export function placeOf(place: Place, owner: Members, member: string): Place {
  switch (place) {
    case 'form':
    case 'operation':
      return memberPlace(owner, member);
    case 'expression':
      // `$ref` is a path; the bodies of the others are members with a meaning.
      return member === '$ref' ? 'names' : 'form';
    case 'filter':
      return filterPlace(owner, member);
    case 'aliases':
      return 'operation';
    case 'bindings':
      return 'expression';
    default:
      return place;
  }
}

/** The place of an element, when its array stands at `place`. */
export function itemPlace(place: Place): Place {
  if (place === 'rows') return 'inserted';
  return place === 'expressions' ? 'expression' : place;
}
