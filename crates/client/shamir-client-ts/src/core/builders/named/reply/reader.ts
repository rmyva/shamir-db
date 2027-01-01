/**
 * One walk from the JSON of a named reply to its values: tags become `bigint`,
 * bytes and floats. The server tags every map of a user that looks like a tag,
 * so no place has to be known here, but for the rules of a schema: a whole
 * float of theirs stays one, or the rule could not be set again.
 *
 * PLATFORM-AGNOSTIC.
 */

import { setNamed } from '../../../support/dictionary/field-map.js';
import { migrationFloat } from '../../admin/schema-migration/model/float.js';
import { expression } from '../../read/expression.js';
import { NamedFormError, placeText, type Step } from '../error.js';
import { scalarTag } from './scalar-tag.js';

type Members = Record<string, unknown>;

/** Replies nest no deeper (section 15 of `NAMED_FORM.md`). */
const MAX_NESTING = 256;

/** The one expression a reply can hold: the `default` of a schema rule. */
const RULE_EXPRESSIONS: ReadonlySet<string> = new Set(['$fn', '$ref', '$expr', '$cond']);

/** The member that names the table in a record with the rules of its schema. */
const RULED = ['get_table_schema', 'describe_table'] as const;

export function isMembers(value: unknown): value is Members {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

export class ReplyReader {
  private readonly path: Step[] = [];
  private isRule = false;

  read(json: unknown): unknown {
    if (typeof json !== 'object' || json === null) return json;
    if (this.path.length >= MAX_NESTING) throw this.refusal(`nested deeper than ${MAX_NESTING} levels`);
    if (Array.isArray(json)) return json.map((item, index) => this.at(index, item));
    const members = json as Members;
    const [name, ...others] = Object.keys(members);
    return name !== undefined && others.length === 0 && name.startsWith('$')
      ? this.tagged(name, members)
      : this.members(members);
  }

  /** An object with the one key `name`. */
  private tagged(name: string, members: Members): unknown {
    const content = members[name];
    if (name === '$map') {
      if (!isMembers(content)) throw this.refusal('$map takes an object');
      this.path.push(name);
      const map = this.members(content);
      this.path.pop();
      return map;
    }
    if (name === '$set') {
      if (!Array.isArray(content)) throw this.refusal('$set takes an array');
      return new Set(this.at(name, content) as unknown[]);
    }
    if (RULE_EXPRESSIONS.has(name)) return expression(this.members(members));
    // A part of a default no request can say; `toNamedRequest` refuses it.
    if (name === '$unnamed') return { $unnamed: content };
    const scalar = scalarTag(name, content, (reason) => this.refusal(reason));
    if (scalar === undefined) throw this.refusal(`${JSON.stringify(name)} is no tag of a reply`);
    const isWhole = name === '$f64' && Number.isInteger(scalar.value);
    return isWhole && this.isRule ? migrationFloat(scalar.value as number) : scalar.value;
  }

  private members(members: Members): Members {
    const out: Members = {};
    for (const [name, value] of Object.entries(members)) {
      const outer = this.isRule;
      this.isRule ||= name === 'schema' && RULED.some((op) => typeof members[op] === 'string');
      setNamed(out, name, this.at(name, value));
      this.isRule = outer;
    }
    return out;
  }

  private at(step: Step, json: unknown): unknown {
    this.path.push(step);
    const value = this.read(json);
    this.path.pop();
    return value;
  }

  private refusal(reason: string): NamedFormError {
    return new NamedFormError(placeText(this.path), reason, true);
  }
}
