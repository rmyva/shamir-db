/**
 * The mark of an expression. A value `{ $ref: … }` is evaluated by the server
 * only if a `filter.*` constructor made it: JSON cannot carry a symbol, so an
 * object out of a request body is never taken for an expression.
 *
 * PLATFORM-AGNOSTIC.
 */

/** Registered, so that two copies of this package understand each other. */
const EXPRESSION = Symbol.for('@shamir/client.expression');

/** Mark `value` as an expression. Not enumerable: it is not a member of the form. */
export function expression<T extends object>(value: T): T {
  return Object.defineProperty(value, EXPRESSION, { value: true });
}

/** Whether a `filter.*` constructor made `value`. */
export function isExpression(value: object): boolean {
  return Object.hasOwn(value, EXPRESSION);
}
