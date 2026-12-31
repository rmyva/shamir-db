/** Values as an assertion can compare them. */

import { isMigrationFloat } from '../../../../../builders/admin/schema-migration/model/float.js';
import { isExpression } from '../../../../../builders/read/expression.js';

/**
 * `value` with its kinds spelled out. The named form has one integer, so a
 * `number` and a `bigint` of one value are the same; floats, bytes, the mark of
 * an expression and the order of members are not lost.
 */
export function visible(value: unknown): unknown {
  if (typeof value === 'bigint') return `integer ${value}`;
  if (typeof value === 'number') {
    if (Object.is(value, -0)) return 'float -0';
    return `${Number.isSafeInteger(value) ? 'integer' : 'float'} ${value}`;
  }
  if (isMigrationFloat(value)) return `float ${Object.is(value.value, -0) ? '-0' : value.value}`;
  if (typeof value === 'string') return `text ${value}`;
  if (value instanceof Uint8Array) return `bytes ${Buffer.from(value).toString('hex')}`;
  if (value instanceof Set) return { set: [...value].map(visible) };
  if (Array.isArray(value)) return value.map(visible);
  if (typeof value !== 'object' || value === null) return value;
  return {
    expression: isExpression(value),
    members: Object.entries(value)
      .filter(([, member]) => member !== undefined)
      .map(([key, member]) => [key, visible(member)]),
  };
}
