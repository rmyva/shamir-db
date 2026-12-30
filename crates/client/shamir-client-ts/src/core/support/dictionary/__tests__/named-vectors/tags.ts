/**
 * The named form of a value and back: what JSON cannot carry is an object with
 * one key, a tag. `untag` is the reference for the readers in Rust and Go.
 *
 * An expression keeps its form where one may stand. A user map that could be
 * taken for a tag or an expression is written `{"$map": ...}`.
 */

import { expression, isExpression } from '../../../../builders/read/expression.js';
import { setNamed } from '../../field-map.js';
import { placeOf, type Place } from './support/places.js';

/** Keys that make a map an expression, whatever else it holds. */
const EXPRESSIONS: ReadonlySet<string> = new Set(['$fn', '$query', '$expr', '$cond', '$param', '$event']);

const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;
const U64_MAX = (1n << 64n) - 1n;

const INTEGER = /^(?:0|-?[1-9][0-9]*)$/;
const DECIMAL = /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?$/;
const FLOAT = /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/;

type Members = Record<string, unknown>;

function isMembers(value: unknown): value is Members {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    && !(value instanceof Uint8Array) && !(value instanceof Set);
}

/** A map that needs `$map`: one key that starts with `$`, or a key of an expression. */
function isAmbiguous(map: Members): boolean {
  const keys = Object.keys(map);
  return (keys.length === 1 && keys[0]!.startsWith('$')) || keys.some((key) => EXPRESSIONS.has(key));
}

function mapMembers(members: Members, place: Place, convert: (value: unknown, place: Place) => unknown): Members {
  const out: Members = {};
  for (const [key, value] of Object.entries(members)) {
    const stored = place === 'written' || place === 'data';
    // A member left undefined is not sent; in a record it is stored as null.
    if (value === undefined && !stored) continue;
    setNamed(out, key, convert(value ?? null, placeOf(place, members, key)));
  }
  return out;
}

function tagInteger(value: bigint): unknown {
  if (value >= BigInt(Number.MIN_SAFE_INTEGER) && value <= BigInt(Number.MAX_SAFE_INTEGER)) return Number(value);
  if (value >= I64_MIN && value <= I64_MAX) return { $i64: String(value) };
  return value > 0n && value <= U64_MAX ? { $u64: String(value) } : { $big: String(value) };
}

function tagNumber(value: number, place: Place): unknown {
  const plain = Number.isInteger(value) ? Number.isSafeInteger(value) && !Object.is(value, -0) : Number.isFinite(value);
  if (plain) return value;
  if (place !== 'reply') {
    throw new TypeError(`TypeScript does not send ${Object.is(value, -0) ? '-0' : value} as the float it is`);
  }
  return { $f64: Object.is(value, -0) ? '-0' : String(value) };
}

/** The JSON of `value`, which stands at `place`. */
export function tag(value: unknown, place: Place): unknown {
  if (value === null || typeof value === 'string' || typeof value === 'boolean') return value;
  if (typeof value === 'bigint') return tagInteger(value);
  if (typeof value === 'number') return tagNumber(value, place);
  if (value instanceof Uint8Array) return { $bin: Buffer.from(value).toString('base64url') };
  if (value instanceof Set) return { $set: [...value].map((item) => tag(item, place)) };
  if (Array.isArray(value)) return value.map((item) => tag(item ?? null, place));
  if (!isMembers(value)) throw new TypeError(`a ${typeof value} has no named form`);
  if (isExpression(value)) return mapMembers(value, 'expression', tag);
  if (place === 'expression') throw new TypeError('an object is no literal: build an expression with filter.*');
  const members = mapMembers(value, place, tag);
  const isUserMap = place === 'written' || place === 'data' || place === 'reply';
  return isUserMap && isAmbiguous(members) ? { $map: members } : members;
}

function textOf(tagName: string, value: unknown, form: RegExp): string {
  if (typeof value !== 'string') throw new TypeError(`${tagName} takes a text`);
  if (!form.test(value)) throw new TypeError(`${tagName}: "${value}" has another form`);
  return value;
}

function integerWithin(tagName: string, value: unknown, low: bigint, high: bigint): bigint {
  const integer = BigInt(textOf(tagName, value, INTEGER));
  if (integer < low || integer > high) throw new RangeError(`${tagName}: ${integer} is out of range`);
  return integer;
}

function untagFloat(value: unknown): number {
  if (value === 'NaN' || value === 'Infinity' || value === '-Infinity') return Number(value);
  const float = Number(textOf('$f64', value, FLOAT));
  if (!Number.isFinite(float)) throw new RangeError(`$f64: ${String(value)} is no 64-bit float`);
  return float;
}

function untagBytes(value: unknown): Uint8Array {
  const text = textOf('$bin', value, /^[A-Za-z0-9_-]*$/);
  const bytes = Buffer.from(text, 'base64url');
  if (bytes.toString('base64url') !== text) throw new TypeError('$bin takes canonical base64url without padding');
  return new Uint8Array(bytes);
}

/** The value of a tag, or `undefined` when `members` is not one. */
function untagged(members: Members, place: Place): { readonly value: unknown } | undefined {
  const [name, ...others] = Object.keys(members);
  if (name === undefined || others.length > 0) return undefined;
  const content = members[name];
  switch (name) {
    case '$i64':
      return { value: integerWithin(name, content, I64_MIN, I64_MAX) };
    case '$u64':
      return { value: integerWithin(name, content, 0n, U64_MAX) };
    case '$big':
      return { value: BigInt(textOf(name, content, INTEGER)) };
    case '$dec':
      // The wire has no decimal and TypeScript no type for one: it is its text.
      return { value: textOf(name, content, DECIMAL) };
    case '$f64':
      return { value: untagFloat(content) };
    case '$bin':
      return { value: untagBytes(content) };
    case '$set':
      if (!Array.isArray(content)) throw new TypeError('$set takes an array');
      return { value: new Set(content.map((item) => untag(item, place))) };
    case '$map':
      if (!isMembers(content)) throw new TypeError('$map takes an object');
      if (place === 'form' || place === 'expression') throw new TypeError('no map may stand here');
      return { value: mapMembers(content, place, untag) };
    default:
      return undefined;
  }
}

/** The value of its JSON; what the place does not take is refused. */
export function untag(json: unknown, place: Place): unknown {
  if (Array.isArray(json)) return json.map((item) => untag(item, place));
  if (!isMembers(json)) return json;
  // Here the keys are names of the caller.
  if (place === 'aliases' || place === 'bindings') return mapMembers(json, place, untag);
  const value = untagged(json, place);
  if (value !== undefined) return value.value;
  if (place === 'form') return mapMembers(json, place, untag);
  const keys = Object.keys(json);
  const isMarked = keys.some((key) => EXPRESSIONS.has(key)) || (place === 'expression' && keys.includes('$ref'));
  if (isMarked && (place === 'expression' || place === 'written')) {
    return expression(mapMembers(json, 'expression', untag));
  }
  if (place === 'expression') throw new TypeError('an object is no literal here');
  if (isAmbiguous(json)) throw new TypeError(`a map with the keys ${keys.join(', ')} is written {"$map": ...}`);
  return mapMembers(json, place, untag);
}
