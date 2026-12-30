/** Keys with a meaning of their own that a map of a user can have as well. */

/** Keys that make a map an expression, whatever else it holds. */
export const EXPRESSION_KEYS: ReadonlySet<string> = new Set(['$fn', '$query', '$expr', '$cond', '$param', '$event']);

/**
 * Whether a map with these keys is written `{"$map": ...}`: as it stands it
 * would be read as a tag or as an expression.
 */
export function needsMapTag(keys: readonly string[]): boolean {
  return (keys.length === 1 && keys[0]!.startsWith('$')) || keys.some((key) => EXPRESSION_KEYS.has(key));
}

/** The keys the server stores in no new record, at any depth. */
export function isReservedKey(key: string): boolean {
  return key === '$ref' || EXPRESSION_KEYS.has(key);
}

/** The tag of a float JSON cannot tell from an integer, or cannot write. */
export function floatTag(value: number): { $f64: string } {
  return { $f64: Object.is(value, -0) ? '-0' : String(value) };
}
