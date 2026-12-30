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
  /** Only data. */
  | 'data';

type Members = Readonly<Record<string, unknown>>;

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

function memberPlace(owner: Members, member: string): Place {
  if ('insert_into' in owner && member === 'values') return 'written';
  if ('update' in owner) {
    if (member === 'set') return 'written';
  } else if ('set' in owner && (member === 'key' || member === 'value')) {
    return 'written';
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
  return place === 'expressions' ? 'expression' : place;
}
