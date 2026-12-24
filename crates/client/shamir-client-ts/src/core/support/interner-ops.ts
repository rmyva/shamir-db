/**
 * Class (a) result-DVal projection (FK1 addendum
 * `field-id-wire-map-results.md` §2(a), task #2377 lane mapts):
 * `field-id-wire.md` §13 gives a CALL's producing repo (`CallOp.repo`) and
 * the addendum says `resultValue` map keys are `K(F)` field ids of that
 * repo's dictionary, never spellings.
 *
 * The decoded result value tree (`readDVal` / `readRowDVal` named form) has
 * user maps as `{ entries: [{ key: F, value: DVal }, ...] }` in insertion
 * order. `decodeResultDvalMap` translates every map key back to its
 * spelling through the producing repo's delivered dictionary (the per-repo
 * `FieldMap` in `DictionaryCache`), recursing through arrays and nested
 * maps. A missing id triggers ONE explicit refresh of the producing repo
 * (the caller's op-60 hook, parent §B.4), then a retry of the buffered
 * result. A second miss fails closed with a typed fault object carrying
 * WireFault code 1 `unknown_field_id` and the offending numeric key — never
 * a spelling (none exists) and never a raw guest map.
 *
 * PLATFORM-AGNOSTIC.
 */

import { setNamed } from './dictionary/field-map.js';

/** New fault-code namespace (field-id-wire.md §15): 1 unknown_field_id. */
export const WIRE_FAULT_UNKNOWN_FIELD_ID = 1;

/** Typed decode-side fault: the offending map key index and numeric id. */
export interface ResultDvalFault {
  readonly kind: 'wire_fault';
  readonly code: typeof WIRE_FAULT_UNKNOWN_FIELD_ID;
  /** Zero-based index of the offending entry inside its map. */
  readonly keyIndex: number;
  /** The unresolved numeric field id (no spelling is ever echoed). */
  readonly fieldId: bigint;
}

/** The projection outcome: the spelling-keyed tree or one typed fault. */
export type ResultDvalDecodeResult =
  | { readonly ok: true; readonly value: unknown }
  | { readonly ok: false; readonly fault: ResultDvalFault };

/** One explicit refresh of the producing repo's delivered dictionary. */
export type DictionaryRefresher = (database: string, repo: string) => Promise<void>;

/** The structural slice of `FieldMap` / `DictionaryCache` this module reads. */
export interface DvalFieldDictionary {
  fieldMap(database: string, repo: string): { getName(id: bigint): string | undefined } | undefined;
}

interface DvalMapEntry {
  readonly key: unknown;
  readonly value: unknown;
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

/** The decoder's ordered DVal map form `{ entries: [{ key, value }] }`. */
function dvalEntries(value: unknown): readonly DvalMapEntry[] | undefined {
  if (!isPlainRecord(value)) return undefined;
  const entries = value['entries'];
  if (!Array.isArray(entries)) return undefined;
  for (const entry of entries) {
    if (!isPlainRecord(entry) || !('key' in entry) || !('value' in entry)) return undefined;
  }
  return entries as DvalMapEntry[];
}

function entryFieldId(key: unknown): bigint {
  if (typeof key === 'bigint') return key;
  if (typeof key === 'number' && Number.isSafeInteger(key)) return BigInt(key);
  throw new TypeError('result DVal map key must be a numeric field id');
}

function projectDval(
  cache: DvalFieldDictionary,
  database: string,
  repo: string,
  value: unknown,
): ResultDvalDecodeResult {
  if (Array.isArray(value)) {
    const items: unknown[] = [];
    for (const item of value) {
      const projected = projectDval(cache, database, repo, item);
      if (!projected.ok) return projected;
      items.push(projected.value);
    }
    return { ok: true, value: items };
  }
  const entries = dvalEntries(value);
  if (entries !== undefined) {
    const map = cache.fieldMap(database, repo);
    const out: Record<string, unknown> = {};
    for (let index = 0; index < entries.length; index += 1) {
      const entry = entries[index]!;
      const fieldId = entryFieldId(entry.key);
      const name = map?.getName(fieldId);
      if (name === undefined) {
        return {
          ok: false,
          fault: { kind: 'wire_fault', code: WIRE_FAULT_UNKNOWN_FIELD_ID, keyIndex: index, fieldId },
        };
      }
      const projected = projectDval(cache, database, repo, entry.value);
      if (!projected.ok) return projected;
      setNamed(out, name, projected.value);
    }
    return { ok: true, value: out };
  }
  // Scalars, BIN leaves, boxed `{ f64 }` and reflective-key leaves pass through.
  return { ok: true, value };
}

/**
 * Project one decoded CALL result `DVal` tree through the producing repo's
 * delivered dictionary.
 *
 * A missing id triggers exactly ONE `refresh(database, repo)` and a retry of
 * the whole buffered tree; a second miss (or no refresh hook) returns the
 * typed `WireFault` code 1 fault object. `database` and `repo` are the
 * request database and `CallOp.repo` (the producing repo).
 */
export async function decodeResultDvalMap(
  cache: DvalFieldDictionary,
  database: string,
  repo: string,
  value: unknown,
  refresh?: DictionaryRefresher,
): Promise<ResultDvalDecodeResult> {
  const first = projectDval(cache, database, repo, value);
  if (first.ok || refresh === undefined) return first;
  await refresh(database, repo);
  return projectDval(cache, database, repo, value);
}
