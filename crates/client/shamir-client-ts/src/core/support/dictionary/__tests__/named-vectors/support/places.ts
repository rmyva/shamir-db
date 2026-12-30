/** What may stand where in a named request (sections 3 to 5 of `NAMED_FORM.md`). */

import { FILTER_VARIANTS } from '../../../../wire-dict/adapters/impl/c4d/bridge/lower-filter.js';

export type Place =
  /** Members of the request language, or one of its scalars. */
  | 'form'
  /** An object keyed by aliases; its values are members. */
  | 'aliases'
  /** An object keyed by bindings; its values are expressions. */
  | 'bindings'
  /** A literal or an expression. */
  | 'expression'
  /** Data of a written record; an expression may stand in it. */
  | 'written'
  /** Only data. */
  | 'data'
  /** Anywhere in a reply: user data, or members of the reply. */
  | 'reply';

type Members = Readonly<Record<string, unknown>>;

/** Members that mean the same wherever they stand. */
const MEMBERS: Readonly<Record<string, Place>> = {
  queries: 'aliases',
  bind: 'bindings',
  over: 'expression',
  params: 'expression',
  args: 'expression',
  input: 'expression',
  default: 'expression',
  then: 'expression',
  else: 'expression',
  one_of: 'data',
  functional_args: 'data',
};

/** Members of a filter that hold values. */
const OPERANDS: ReadonlySet<string> = new Set(['value', 'values', 'from', 'to', 'left', 'right', 'expr_args']);

function memberPlace(owner: Members, member: string): Place {
  if ('insert_into' in owner && member === 'values') return 'written';
  if ('update' in owner && member === 'set') return 'written';
  if ('set' in owner && !('update' in owner) && (member === 'key' || member === 'value')) return 'written';
  if (owner['mode'] === 'After' && member === 'key') return 'data';
  if (typeof owner['op'] === 'string' && FILTER_VARIANTS.includes(owner['op']) && OPERANDS.has(member)) {
    return 'expression';
  }
  return Object.hasOwn(MEMBERS, member) ? MEMBERS[member]! : 'form';
}

/** The place of `owner[member]`, when `owner` stands at `place`. */
export function placeOf(place: Place, owner: Members, member: string): Place {
  switch (place) {
    case 'form':
      return memberPlace(owner, member);
    case 'aliases':
    case 'expression':
      return 'form';
    case 'bindings':
      return 'expression';
    default:
      return place;
  }
}
