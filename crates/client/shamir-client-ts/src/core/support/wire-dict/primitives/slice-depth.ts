import { SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_STRUCTS } from '../ids/generated/nested.gen.js';

interface DepthStructField {
  readonly type: string;
}

interface DepthStructTable {
  readonly fields: readonly DepthStructField[];
}

interface DepthExtEnumVariant {
  readonly unit: boolean;
  readonly fields: readonly DepthStructField[];
}

interface DepthExtEnumTable {
  readonly variants: readonly DepthExtEnumVariant[];
}

const DEPTH_ENUMS: Readonly<Record<string, readonly string[]>> = SLICE_ENUMS;
const DEPTH_STRUCTS = SLICE_STRUCTS as unknown as Readonly<Record<string, DepthStructTable>>;
const DEPTH_EXT_ENUMS = SLICE_EXT_ENUMS as unknown as Readonly<Record<string, DepthExtEnumTable>>;

function depthOfType(type: string, seen: Set<string>): number {
  if (seen.has(type)) {
    return 1;
  }
  seen.add(type);
  const hasChildren = (candidate: string): boolean =>
    DEPTH_STRUCTS[candidate] !== undefined || DEPTH_EXT_ENUMS[candidate] !== undefined || DEPTH_ENUMS[candidate] !== undefined;
  let best = 1;
  const table = DEPTH_STRUCTS[type];
  if (table !== undefined) {
    for (const field of table.fields) {
      if (hasChildren(field.type)) {
        best = Math.max(best, 1 + depthOfType(field.type, new Set(seen)));
      }
    }
  }
  const extTable = DEPTH_EXT_ENUMS[type];
  if (extTable !== undefined) {
    for (const variant of extTable.variants) {
      if (variant.unit) continue;
      for (const field of variant.fields) {
        if (hasChildren(field.type)) {
          best = Math.max(best, 1 + depthOfType(field.type, new Set(seen)));
        }
      }
    }
  }
  return best;
}

function computeSliceDepthBudget(): number {
  let best = 1;
  for (const type of Object.keys(DEPTH_STRUCTS)) {
    best = Math.max(best, depthOfType(type, new Set()));
  }
  for (const type of Object.keys(DEPTH_EXT_ENUMS)) {
    best = Math.max(best, depthOfType(type, new Set()));
  }
  for (const type of Object.keys(DEPTH_ENUMS)) {
    best = Math.max(best, depthOfType(type, new Set()));
  }
  // Root payload structs add one level above the generated slice-type graph.
  return best + 1;
}

/** Table-derived bound for known typed slice reads; generic skips use MAX_SKIP_DEPTH. */
export const SLICE_DEPTH_BUDGET = computeSliceDepthBudget();

/** Encoding the caller's own request: recursive filters nest far past the
 * table bound; the server caps a raw body at this depth (`MAX_RAW_WIRE_DEPTH`). */
export const REQUEST_DEPTH_BUDGET = 256;
