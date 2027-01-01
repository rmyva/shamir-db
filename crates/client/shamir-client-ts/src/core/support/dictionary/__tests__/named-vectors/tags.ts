/**
 * What the corpus needs beside the package. `toNamedRequest` writes requests
 * and `fromNamedReply` reads replies; here are the other two directions.
 * `untag` of a request is the reference for the readers in Rust and Go.
 *
 * An expression keeps its form where one may stand. A user map that could be
 * taken for a tag or an expression is written `{"$map": ...}`.
 */

import { isMigrationFloat, migrationFloat } from '../../../../builders/admin/schema-migration/model/float.js';
import { EXPRESSION_KEYS, floatTag, needsMapTag } from '../../../../builders/named/marks.js';
import { ReplyReader } from '../../../../builders/named/reply/reader.js';
import { scalarTag } from '../../../../builders/named/reply/scalar-tag.js';
import { isRecord, itemPlace, placeOf, type Place as RequestPlace } from '../../../../builders/named/request/place.js';
import { Tagger } from '../../../../builders/named/request/tagger.js';
import { expression, isExpression } from '../../../../builders/read/expression.js';
import { setNamed } from '../../field-map.js';

/** A place of a request, or anywhere in a reply. */
export type Place = RequestPlace | 'reply';

type Members = Record<string, unknown>;

/** Places where an object has the members of the request language. */
const FORMS: ReadonlySet<Place> = new Set<Place>([
  'form', 'operation', 'filter', 'names', 'id', 'binding', 'constant', 'float',
]);

function isMembers(value: unknown): value is Members {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    && !(value instanceof Uint8Array) && !(value instanceof Set);
}

/** Of the default of a rule: an expression, or the part of one that has no form. */
function isRulePart(value: Members): boolean {
  return isExpression(value) || Object.keys(value).join() === '$unnamed';
}

/** What the server writes for a value of a reply: floats no request has, else as stored data. */
function tagReply(value: unknown): unknown {
  if (isMigrationFloat(value)) return floatTag(value.value);
  if (typeof value === 'number') {
    const isPlain = Number.isInteger(value)
      ? Number.isSafeInteger(value) && !Object.is(value, -0)
      : Number.isFinite(value);
    return isPlain ? value : floatTag(value);
  }
  if (value instanceof Set) return { $set: [...value].map(tagReply) };
  if (Array.isArray(value)) return value.map((item) => tagReply(item ?? null));
  if (!isMembers(value)) return new Tagger(false).tag(value, 'data');
  const out: Members = {};
  for (const [key, member] of Object.entries(value)) {
    if (member !== undefined) setNamed(out, key, tagReply(member));
  }
  return needsMapTag(Object.keys(out)) && !isRulePart(value) ? { $map: out } : out;
}

/** The JSON of `value`, which stands at `place`. */
export function tag(value: unknown, place: Place): unknown {
  return place === 'reply' ? tagReply(value) : new Tagger(false).tag(value, place);
}

function untagMembers(members: Members, place: RequestPlace): Members {
  const out: Members = {};
  for (const [key, value] of Object.entries(members)) {
    setNamed(out, key, untag(value, placeOf(place, members, key)));
  }
  return out;
}

/** The value of a tag, or `undefined` when `members` is not one. */
function untagged(members: Members, place: RequestPlace): { readonly value: unknown } | undefined {
  const [name, ...others] = Object.keys(members);
  if (name === undefined || others.length > 0) return undefined;
  const content = members[name];
  switch (name) {
    case '$set':
      if (!Array.isArray(content)) throw new TypeError('$set takes an array');
      return { value: new Set(content.map((item) => untag(item, place))) };
    case '$map':
      if (!isMembers(content)) throw new TypeError('$map takes an object');
      if (FORMS.has(place) || place === 'expression') throw new TypeError('no map may stand here');
      return { value: untagMembers(content, place) };
    default: {
      const scalar = scalarTag(name, content, (reason) => new TypeError(reason));
      // As a plain number it would be an integer, except where every number is a float.
      const isWhole = name === '$f64' && place !== 'float' && Number.isInteger(scalar?.value);
      return isWhole ? { value: migrationFloat(scalar!.value as number) } : scalar;
    }
  }
}

/** The value of its JSON; what the place does not take is refused. */
export function untag(json: unknown, place: Place): unknown {
  if (place === 'reply') return new ReplyReader().read(json);
  if (Array.isArray(json)) return json.map((item) => untag(item, itemPlace(place)));
  if (!isMembers(json)) return json;
  // Here the keys are names of the caller.
  if (place === 'aliases' || place === 'bindings') return untagMembers(json, place);
  const at = itemPlace(place);
  const value = untagged(json, at);
  if (value !== undefined) return value.value;
  if (FORMS.has(at)) return untagMembers(json, at);
  const keys = Object.keys(json);
  const isMarked = keys.some((key) => EXPRESSION_KEYS.has(key)) || (at === 'expression' && keys.includes('$ref'));
  if (isMarked && (at === 'expression' || isRecord(at))) return expression(untagMembers(json, 'expression'));
  if (at === 'expression') throw new TypeError('an object is no literal here');
  if (needsMapTag(keys)) throw new TypeError(`a map with the keys ${keys.join(', ')} is written {"$map": ...}`);
  return untagMembers(json, at);
}
