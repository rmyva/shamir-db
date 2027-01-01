/**
 * A schema rule out of a reply in the form a request takes it: the inverse of
 * `lowerFieldRuleDto` and of `bridge/lower-filter.ts`. A rule that was read can
 * be set again and has the same bytes.
 *
 * PLATFORM-AGNOSTIC.
 */

import { migrationFloat } from '../../../../../builders/admin/schema-migration/model/float.js';
import { expression } from '../../../../../builders/read/expression.js';
import { setNamed } from '../../../../dictionary/field-map.js';
import { FILTER_MEMBERS } from './bridge/lower-filter.js';
import { isPlainRecord } from './bridge/lower-schema.js';

type Rec = Record<string, unknown>;

/** The name of a field id in the repository of the rule. */
export type NameOf = (id: bigint) => Promise<string>;

/**
 * Parts of an expression without a form of their own. A request with the mark
 * `{ $unnamed: … }` is refused; the Rust and the Go reader give the same.
 */
const UNNAMED: ReadonlyMap<unknown, string> = new Map([
  ['QueryRef', 'query'], ['Param', 'param'], ['LiteralKey', 'key'], ['Navigation', 'path'], ['Reactive', 'event'],
]);

/** Members that are left out of a rule when they are `false`. */
const FLAGS: ReadonlySet<string> = new Set(['keyset_safe', 'auto_now', 'auto_now_add']);

/** Integers as everywhere in a reply: a `bigint` only beyond the safe range. */
function integerOf(value: bigint): number | bigint {
  const isSafe = value >= BigInt(Number.MIN_SAFE_INTEGER) && value <= BigInt(Number.MAX_SAFE_INTEGER);
  return isSafe ? Number(value) : value;
}

/** A whole float as a plain number would be set again as an integer. */
function floatOf(value: number): unknown {
  return Number.isInteger(value) ? migrationFloat(value) : value;
}

class RuleReader {
  constructor(private readonly nameOf: NameOf) {}

  async rule(raw: Rec): Promise<Rec> {
    const out: Rec = {};
    for (const [key, item] of Object.entries(raw)) {
      if (item === null || (item === false && FLAGS.has(key))) continue;
      // The keys arrive from the server: a plain assignment of `__proto__` would replace the prototype.
      setNamed(out, key, await this.member(key, item));
    }
    return out;
  }

  private async member(key: string, item: unknown): Promise<unknown> {
    switch (key) {
      case 'path':
        return this.path(item);
      case 'min':
      case 'max': {
        const { variant, 0: bound } = item as Rec;
        return variant === 'F64' ? floatOf(bound as number) : this.literal(bound);
      }
      case 'one_of':
        return this.literal(item);
      case 'default':
        return this.value(item);
      case 'compare':
        return { ...(item as Rec), other: await this.path((item as Rec)['other']) };
      case 'foreign_key': {
        const field = await this.path((item as Rec)['ref_field']);
        return { ...(item as Rec), ref_field: Array.isArray(field) && field.length === 1 ? field[0] : field };
      }
      default:
        return this.literal(item);
    }
  }

  /** One by one: the dictionary is fetched once for all names it lacks. */
  private async each(items: unknown, read: (item: unknown) => Promise<unknown>): Promise<unknown[]> {
    const out: unknown[] = [];
    for (const item of items as readonly unknown[]) out.push(await read(item));
    return out;
  }

  /** A path of field ids; the other targets have no names in them. */
  private async path(raw: unknown): Promise<unknown> {
    if (Array.isArray(raw)) return this.each(raw, (id) => this.nameOf(BigInt(id as number | bigint)));
    if (!isPlainRecord(raw)) return raw;
    if ('output' in raw || '0' in raw) return { output: integerOf(BigInt((raw['output'] ?? raw['0']) as number | bigint)) };
    return { identity: true };
  }

  /** Data: a map of it has field ids as its keys. */
  private async literal(raw: unknown): Promise<unknown> {
    if (typeof raw === 'bigint') return integerOf(raw);
    if (Array.isArray(raw)) return this.each(raw, (item) => this.literal(item));
    if (!isPlainRecord(raw)) return raw;
    const { f64, entries } = raw;
    if (typeof f64 === 'number') return floatOf(f64);
    if (!Array.isArray(entries)) return raw;
    const out: Rec = {};
    for (const { key, value } of entries as readonly { key: bigint; value: unknown }[]) {
      setNamed(out, await this.nameOf(key), await this.literal(value));
    }
    return out;
  }

  /** A `FilterValue`: a literal, or an expression with the mark of `filter.*`. */
  private async value(raw: unknown): Promise<unknown> {
    const { variant, value, path, call, expr, cond } = raw as Rec;
    switch (variant) {
      case 'Null':
        return null;
      case 'Float':
        return floatOf(value as number);
      case 'Array':
        return this.values(value);
      case 'LiteralDocument':
        return this.literal(value);
      case 'FieldRef':
        return expression({ $ref: await this.path(path) });
      case 'FnCall': {
        if (typeof call === 'string') return expression({ $fn: call });
        const { name, args } = call as Rec;
        return expression({ $fn: { name, args: await this.values(args) } });
      }
      case 'Expr': {
        const { op, args } = expr as Rec;
        return expression({ $expr: { op, args: await this.values(args) } });
      }
      case 'Cond': {
        const { if: condition, then, else: otherwise } = cond as Rec;
        return expression({
          $cond: {
            if: await this.filter(condition),
            then: await this.value(then),
            else: await this.value(otherwise),
          },
        });
      }
      default: {
        const unnamed = UNNAMED.get(variant);
        return unnamed === undefined ? this.literal(value) : { $unnamed: unnamed };
      }
    }
  }

  private values(raw: unknown): Promise<unknown[]> {
    return this.each(raw, (item) => this.value(item));
  }

  private async filter(raw: unknown): Promise<Rec> {
    const { variant, ...given } = raw as Rec;
    const out: Rec = { op: variant };
    for (const [name, kind] of FILTER_MEMBERS[String(variant)] ?? []) {
      const member = given[name];
      // What the wire leaves out is read as null.
      if (member === null || member === undefined) continue;
      switch (kind) {
        case 'field':
          out[name] = await this.path(member);
          break;
        case 'value':
        case 'from':
        case 'to':
        case 'left':
        case 'right':
          out[name] = await this.value(member);
          break;
        case 'values':
        case 'expr_args':
          out[name] = await this.values(member);
          break;
        case 'filters':
          out[name] = await this.each(member, (item) => this.filter(item));
          break;
        case 'filter':
          out[name] = await this.filter(member);
          break;
        default:
          out[name] = member;
      }
    }
    return out;
  }
}

/** One decoded `FieldRuleDto` with names, literals and expressions as a caller writes them. */
export async function publicRule(raw: unknown, nameOf: NameOf): Promise<unknown> {
  return isPlainRecord(raw) ? new RuleReader(nameOf).rule(raw) : raw;
}
