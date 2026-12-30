/**
 * One walk from the values of a built request to the JSON of the named form.
 * What JSON cannot carry exactly becomes an object with one key, a tag. What
 * the form refuses is refused here, with its place.
 *
 * PLATFORM-AGNOSTIC.
 */

import { base64UrlEncode } from '../../../../session-wire/proof.js';
import { hasCanonicalForm } from '../../../protocol/hmac.js';
import { setNamed } from '../../../support/dictionary/field-map.js';
import { requirePlainObject } from '../../../support/wire-dict/adapters/impl/c4d/bridge/lower-schema.js';
import { MigrationFloat } from '../../admin/schema-migration/model/float.js';
import { isExpression } from '../../read/expression.js';
import { NamedFormError, placeText, type Step } from '../error.js';
import { floatTag, needsMapTag } from '../marks.js';
import { settleHmac } from './confirm.js';
import { itemPlace, placeOf, type Place } from './place.js';

type Members = Record<string, unknown>;

/** Limits of the form (section 2 of `NAMED_FORM.md`). */
const MAX_NESTING = 256;
const MAX_VALUES = 2_097_152;
const MAX_ENTRIES = 1_000;
const MAX_FIELD_NAME_BYTES = 256;

const BEYOND_SAFE = 'a number beyond +-(2^53-1) has lost digits: pass a bigint';
const REF_IN_FN = 'a field of the record can be read only by an argument of filter.fn here';

interface Context {
  /** Inside a condition: a literal is only compared, so its text may stand for it. */
  readonly compares: boolean;
  /** Where in an expression of a written record: `$ref` is valid only as an argument of `$fn`. */
  readonly operand: 'outside' | 'inside' | 'argument';
}

/** The rule of the dictionary for a name it registers. */
function isFieldName(name: string): boolean {
  if (name === '' || name === '*' || name.includes('\0')) return false;
  // One UTF-16 unit takes three bytes at most. No encoder at the top level: a bundler would have to keep it.
  return name.length * 3 <= MAX_FIELD_NAME_BYTES || new TextEncoder().encode(name).length <= MAX_FIELD_NAME_BYTES;
}

export class Tagger {
  private readonly path: Step[] = [];
  private values = 0;
  private context: Context = { compares: false, operand: 'outside' };

  constructor(private readonly isConfirmed: boolean) {}

  /** The JSON of `value`, which stands at `place`. */
  tag(value: unknown, place: Place): unknown {
    this.count();
    switch (typeof value) {
      case 'undefined':
        return null;
      case 'boolean':
        return value;
      case 'string':
        if (place === 'binding') this.checkAlias(value);
        return value;
      case 'number':
        return this.number(value, place);
      case 'bigint':
        return this.integer(value, place);
      case 'object':
        if (value !== null) return this.object(value, place);
        if (place === 'id') throw this.refusal('the id of a batch is an unsigned integer or a text');
        return null;
      default:
        throw this.refusal(`a ${typeof value} has no named form`);
    }
  }

  private number(value: number, place: Place): unknown {
    if (!Number.isFinite(value)) throw this.refusal(`${value} has no named form: a number has to be finite`);
    const isExact = !Number.isInteger(value) || Number.isSafeInteger(value);
    const isNegativeZero = Object.is(value, -0);
    switch (place) {
      case 'float':
        return isExact && !isNegativeZero ? value : floatTag(value);
      case 'expression':
      case 'constant':
      case 'written':
      case 'data':
        if (!isExact) throw this.refusal(BEYOND_SAFE);
        return isNegativeZero ? floatTag(value) : value;
      case 'names':
        throw this.refusal('a field is named by its name, not by a number');
      default:
        if (!Number.isInteger(value) || value < 0) throw this.refusal(`expected an unsigned integer, found ${value}`);
        if (!isExact) throw this.refusal(BEYOND_SAFE);
        return isNegativeZero ? 0 : value;
    }
  }

  private integer(value: bigint, place: Place): unknown {
    const isI64 = BigInt.asIntN(64, value) === value;
    const isU64 = BigInt.asUintN(64, value) === value;
    const isSafe = value >= BigInt(Number.MIN_SAFE_INTEGER) && value <= BigInt(Number.MAX_SAFE_INTEGER);
    switch (place) {
      case 'expression':
        if (!isI64 && !this.context.compares) {
          throw this.refusal(`${value} is beyond i64 and has no literal here: write it as a value of a record, `
            + 'or pass its decimal text');
        }
        break;
      case 'written':
      case 'data':
        if (!isI64 && !isU64) throw this.refusal(`${value} is beyond 64 bits and cannot be stored as an integer`);
        break;
      case 'constant':
        if (!isI64) throw this.refusal(`${value} is out of range for i64`);
        break;
      case 'float':
        if (!isSafe) throw this.refusal('expected a number, found a bigint a float cannot hold');
        break;
      case 'names':
        throw this.refusal('a field is named by its name, not by a number');
      default:
        if (!isU64) throw this.refusal(`expected an unsigned 64-bit integer, found ${value}`);
    }
    if (isSafe) return Number(value);
    if (isI64) return { $i64: String(value) };
    return isU64 ? { $u64: String(value) } : { $big: String(value) };
  }

  private object(value: object, place: Place): unknown {
    if (value instanceof Uint8Array) return { $bin: base64UrlEncode(value) };
    // The one value of a builder that is known to be a float.
    if (value instanceof MigrationFloat) return Number.isInteger(value.value) ? floatTag(value.value) : value.value;
    // A value that holds itself ends here, too.
    if (this.path.length >= MAX_NESTING) throw this.refusal(`nested deeper than ${MAX_NESTING} levels`);
    if (Array.isArray(value)) return this.list(value, place);
    this.requirePlain(value);
    const members = value as Members;
    switch (place) {
      case 'filter':
        return this.within({ compares: true, operand: 'outside' }, () => this.members(members, place));
      case 'aliases':
      case 'bindings':
        this.checkAliases(Object.keys(members));
        return this.members(members, place);
      case 'operation':
        return this.operation(members);
      case 'written':
        if (!isExpression(value)) return this.userMap(members, place);
        if ('$ref' in members) throw this.refusal(REF_IN_FN);
        return this.within({ operand: 'inside' }, () => this.expression(members));
      case 'data':
        if (isExpression(value)) throw this.refusal('only a value may stand here, not an expression');
        return this.userMap(members, place);
      case 'expression':
        if (!isExpression(value)) {
          throw this.refusal('an object is no value here: build an expression with filter.*, '
            + 'and check values that come from outside');
        }
        return this.expression(members);
      case 'form':
      case 'names':
        return this.members(members, place);
      default:
        throw this.refusal('an object is no value here');
    }
  }

  private list(items: readonly unknown[], place: Place): unknown[] {
    const tagged = (): unknown[] =>
      Array.from(items, (item, index) => this.at(index, item, itemPlace(place)));
    // A literal list; the arguments of a call are `expressions`.
    return place === 'expression' ? this.within({ operand: this.partOf('inside') }, tagged) : tagged();
  }

  private operation(members: Members): Members {
    const out = this.members(members, 'operation');
    if (hasCanonicalForm(members)) settleHmac(out, this.isConfirmed);
    return out;
  }

  private expression(members: Members): Members {
    if ('$ref' in members && this.context.operand === 'inside') {
      this.path.push('$ref');
      throw this.refusal(REF_IN_FN);
    }
    const operand = this.partOf('$fn' in members ? 'argument' : 'inside');
    return this.within({ operand }, () => this.members(members, 'expression'));
  }

  /** The state inside of a part of an operand; outside of one nothing changes. */
  private partOf(part: Context['operand']): Context['operand'] {
    return this.context.operand === 'outside' ? 'outside' : part;
  }

  /** A map whose keys are field names. */
  private userMap(members: Members, place: Place): Members {
    if (!needsMapTag(Object.keys(members))) return this.members(members, place);
    this.path.push('$map');
    const map = this.members(members, place);
    this.path.pop();
    return { $map: map };
  }

  private members(members: Members, place: Place): Members {
    // A member left undefined is not sent; where the caller names the keys it is null.
    const keepsUndefined = place === 'written' || place === 'data' || place === 'bindings';
    const out: Members = {};
    for (const [name, value] of Object.entries(members)) {
      if (value === undefined && !keepsUndefined) continue;
      this.count();
      if (place === 'written' && !isFieldName(name)) {
        this.path.push(name);
        throw this.refusal(`no field can have this name: 1 to ${MAX_FIELD_NAME_BYTES} bytes, no NUL, not "*"`);
      }
      setNamed(out, name, this.at(name, value, placeOf(place, members, name)));
    }
    return out;
  }

  private at(step: Step, value: unknown, place: Place): unknown {
    this.path.push(step);
    const tagged = this.tag(value, place);
    this.path.pop();
    return tagged;
  }

  private within<T>(context: Partial<Context>, walk: () => T): T {
    const outer = this.context;
    this.context = { ...outer, ...context };
    const result = walk();
    this.context = outer;
    return result;
  }

  private checkAliases(names: readonly string[]): void {
    if (names.length > MAX_ENTRIES) throw this.refusal(`more than ${MAX_ENTRIES} names`);
    const given = new Set<string>();
    for (const name of names) {
      this.path.push(name);
      this.checkAlias(name);
      const base = name.startsWith('@') ? name.slice(1) : name;
      if (given.has(base)) throw this.refusal('the name is given twice; a leading "@" is no part of it');
      given.add(base);
      this.path.pop();
    }
  }

  private checkAlias(name: string): void {
    if (/^[0-9]+$/.test(name)) throw this.refusal(`"${name}" is a number: it would be taken for a slot, not for a name`);
  }

  /** A `Date` or a `Map` would be written as an object without members. */
  private requirePlain(value: object): void {
    try {
      requirePlainObject(value, 'the named form');
    } catch (error) {
      throw this.refusal((error as Error).message);
    }
  }

  private count(): void {
    this.values += 1;
    if (this.values > MAX_VALUES) throw this.refusal(`a request holds at most ${MAX_VALUES} values`);
  }

  private refusal(reason: string): NamedFormError {
    return new NamedFormError(placeText(this.path), reason);
  }
}
