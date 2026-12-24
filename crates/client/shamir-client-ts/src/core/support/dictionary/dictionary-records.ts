/**
 * De-intern id-keyed reply rows through the delivered `DictionaryCache`
 * (FK1-D §4, task #2333 — replaces the legacy `deinternResponse` bootstrap).
 *
 * The server returns id-keyed rows as raw msgpack BINs (the `QueryRecord`
 * `IdBytes` form): a map whose keys are the canonical `K(F)` field-key BINs
 * (minimal 1/2/4/8-byte little-endian FieldId). Rows are mapped back to
 * spellings through the cache's reverse map across the batch's repos; the
 * PUBLIC result shape keeps names as keys.
 *
 * An unknown id triggers ONE op-60 refresh (a full dump per referenced repo,
 * applied through the caller's refresh hook) and then fails closed with the
 * id in the message — no retry loop, no guessing (FK1-D §3).
 *
 * The hand-written decoder is bounded by MAX_DECODE_DEPTH = 128, exactly as
 * permissive as the Rust reference client's
 * `decoder.set_max_depth(128)`
 * (`crates/client/shamir-client/src/interner_cache/ops.rs`); anything
 * deeper is refused with a typed `ShamirDbError` BEFORE any recursion that
 * could overflow the native stack.
 *
 * PLATFORM-AGNOSTIC.
 */

import { decode as msgpackDecode } from '@msgpack/msgpack';
import { ShamirDbError } from '../errors.js';
import type { BatchResponse, QueryResult } from '../../types/write/batch.js';
import type { WireValue } from '../../types/write/write.js';
import type { DictionaryCache } from './dictionary-cache.js';
import { setNamed } from './field-map.js';

/** Conservative nesting-depth ceiling (see module doc). */
const MAX_DECODE_DEPTH = 128;

/** The refresh hook: ONE op-60 dump for `(database, repo)`, applied to the
 * cache by the caller (the session layer) before the retry. */
export type DictionaryRefresh = (database: string, repo: string) => Promise<void>;

function deinternError(detail: string): ShamirDbError {
  return new ShamirDbError('decode', `id-keyed record de-intern failed: ${detail}`);
}

/** Decode a minimal-width LE bin key back to a bigint FieldId. */
function leBytesToId(bytes: Uint8Array): bigint {
  let id = 0n;
  for (let i = bytes.length - 1; i >= 0; i -= 1) id = (id << 8n) | BigInt(bytes[i]!);
  return id;
}

function byteAt(bytes: Uint8Array, pos: number, what: string): number {
  if (!(pos < bytes.length)) throw deinternError(`${what} truncated at offset ${pos}`);
  return bytes[pos] as number;
}

function u16beAt(bytes: Uint8Array, pos: number, what: string): number {
  return (byteAt(bytes, pos, what) << 8) | byteAt(bytes, pos + 1, what);
}

function u32beAt(bytes: Uint8Array, pos: number, what: string): number {
  return ((byteAt(bytes, pos, what) << 24) | (byteAt(bytes, pos + 1, what) << 16) |
    (byteAt(bytes, pos + 2, what) << 8) | byteAt(bytes, pos + 3, what)) >>> 0;
}

// ── resolution through the DictionaryCache ──────────────────────────────────

/** Resolve an id to a name using any of the repos' delivered maps. */
function resolveId(cache: DictionaryCache, db: string, id: bigint, repos: readonly string[]): string | undefined {
  for (const repo of repos) {
    const name = cache.fieldMap(db, repo)?.getName(id);
    if (name !== undefined) return name;
  }
  return undefined;
}

/**
 * De-intern every id-keyed record in `response` back to name-keyed objects.
 *
 * A record that is a `Uint8Array` is the id-keyed msgpack row: decoded
 * manually (bin-keyed maps are not supported by @msgpack/msgpack's default
 * decoder), keys resolved through the cache across `repos`. An unknown id
 * awaits ONE `refresh` per referenced repo (op 60) and retries the
 * resolution once; a still-unknown id fails closed with the id in the
 * message. Records of any other shape pass through untouched.
 */
export async function deinternRecords(
  cache: DictionaryCache,
  db: string,
  response: BatchResponse,
  repos: readonly string[],
  refresh?: DictionaryRefresh,
): Promise<BatchResponse> {
  for (const result of Object.values(response.results)) {
    await deinternQueryResult(cache, db, result, repos, refresh);
  }
  return response;
}

/**
 * Await ONE refresh round: each referenced repo at most once. A refresh that
 * brings another incarnation fails: the ids belong to the replaced dictionary.
 */
async function refreshOnce(
  cache: DictionaryCache,
  db: string,
  repos: readonly string[],
  refresh: DictionaryRefresh,
  refreshed: Set<string>,
): Promise<void> {
  for (const repo of repos) {
    if (refreshed.has(repo)) continue;
    refreshed.add(repo);
    const before = cache.incarnationOf(db, repo);
    await refresh(db, repo);
    const after = cache.incarnationOf(db, repo);
    if (before !== undefined && after !== undefined && before.some((byte, i) => byte !== after[i])) {
      throw deinternError(`repo ${db}.${repo} was replaced; the reply belongs to the replaced dictionary`);
    }
  }
}

async function deinternQueryResult(
  cache: DictionaryCache,
  db: string,
  result: QueryResult,
  repos: readonly string[],
  refresh: DictionaryRefresh | undefined,
): Promise<void> {
  const refreshed = new Set<string>();
  for (let i = 0; i < result.records.length; i++) {
    const rec = result.records[i];
    if (rec instanceof Uint8Array) {
      // Id-keyed bytes row. Decode manually (bin-keyed maps are not
      // supported by @msgpack/msgpack's default decoder).
      result.records[i] = await decodeIdKeyedRecord(cache, db, rec, repos, refresh, refreshed);
    }
  }
}

/**
 * Manually decode an id-keyed msgpack record and map the bin keys to field
 * names through the cache. The format is a msgpack map where keys are bin
 * (LE id bytes) and values are standard msgpack values.
 *
 * Uses a cursor-based parser for the top-level map and nested maps with bin
 * keys; delegates scalar/array/string-keyed-map values to
 * `@msgpack/msgpack.decode()`. On an unknown id, ONE refresh round is
 * awaited (each referenced repo at most once) before the resolution
 * retries; a second miss fails closed with the id in the message.
 */
async function decodeIdKeyedRecord(
  cache: DictionaryCache,
  db: string,
  bytes: Uint8Array,
  repos: readonly string[],
  refresh: DictionaryRefresh | undefined,
  refreshed: Set<string>,
): Promise<Record<string, WireValue>> {
  const cursor = { pos: 0 };
  const result = await decodeIdKeyedMapFromBytes(cache, db, bytes, cursor, repos, refresh, refreshed, 0);
  // Full-consumption check: a valid record ends exactly at the last byte.
  // Trailing garbage must be refused, not silently ignored.
  if (cursor.pos !== bytes.length) {
    throw deinternError(
      `trailing bytes after record: parsed ${cursor.pos} of ${bytes.length} bytes`,
    );
  }
  return result;
}

/** Read a msgpack map with bin keys from `bytes` starting at `cursor.pos`. */
async function decodeIdKeyedMapFromBytes(
  cache: DictionaryCache,
  db: string,
  bytes: Uint8Array,
  cursor: { pos: number },
  repos: readonly string[],
  refresh: DictionaryRefresh | undefined,
  refreshed: Set<string>,
  depth: number,
): Promise<Record<string, WireValue>> {
  if (depth > MAX_DECODE_DEPTH) {
    throw deinternError(`id-keyed map nesting exceeds the depth limit (${MAX_DECODE_DEPTH})`);
  }
  const count = readMapLen(bytes, cursor);
  const result: Record<string, WireValue> = {};

  for (let i = 0; i < count; i++) {
    // Read key: expected to be bin (0xc4 = bin8).
    const keyMarker = byteAt(bytes, cursor.pos++, 'bin key marker');
    if (keyMarker !== 0xc4 && keyMarker !== 0xc5 && keyMarker !== 0xc6) {
      throw deinternError(
        `expected bin key marker, got 0x${keyMarker.toString(16)}`,
      );
    }
    let keyLen: number;
    if (keyMarker === 0xc4) {
      keyLen = byteAt(bytes, cursor.pos++, 'bin8 key length');
    } else if (keyMarker === 0xc5) {
      keyLen = u16beAt(bytes, cursor.pos, 'bin16 key length');
      cursor.pos += 2;
    } else {
      keyLen = u32beAt(bytes, cursor.pos, 'bin32 key length');
      cursor.pos += 4;
    }
    const keyBytes = bytes.subarray(cursor.pos, cursor.pos + keyLen);
    cursor.pos += keyLen;
    const id = leBytesToId(keyBytes);

    let name = resolveId(cache, db, id, repos);
    if (name === undefined && refresh !== undefined) {
      // FK1-D §3: ONE refresh (op-60 dump per referenced repo), then the
      // resolution retries once. A second miss fails closed.
      await refreshOnce(cache, db, repos, refresh, refreshed);
      name = resolveId(cache, db, id, repos);
    }
    if (name === undefined) {
      throw deinternError(
        `field id ${id} not found in the delivered dictionary (db=${db}, repos=${repos.join(',') || 'none'}); one op-60 refresh was applied`,
      );
    }

    // Read value: peek at the marker to decide how to decode.
    const valMarker = byteAt(bytes, cursor.pos, 'map value');
    let value: WireValue;
    if (isMapMarker(valMarker)) {
      // Nested map — recurse with a depth bound (typed refusal before
      // recursing, so the stack cannot be exhausted).
      value =
        await decodeIdKeyedMapFromBytes(cache, db, bytes, cursor, repos, refresh, refreshed, depth + 1) as WireValue;
    } else {
      // Non-map value: find value extent and decode with @msgpack/msgpack.
      const valStart = cursor.pos;
      // Scanner inherits THIS map's depth budget: resetting to 0 here would
      // let containers nested inside the value recurse a fresh 128 levels
      // on top of the maps already descended, silently doubling the real
      // recursion budget.
      skipMsgpackValue(bytes, cursor, depth);
      if (!(cursor.pos <= bytes.length)) {
        // A declared length (bin/str/ext/fixstr) overran the record.
        throw deinternError(
          `value overruns the record (end ${cursor.pos} > length ${bytes.length})`,
        );
      }
      const valBytes = bytes.subarray(valStart, cursor.pos);
      // Untrusted decode boundary: @msgpack/msgpack raises raw library
      // errors (`Error`, `RangeError`) on malformed payloads — convert to
      // the typed refusal so every decode-side rejection is a
      // `ShamirDbError`.
      try {
        value = msgpackDecode(valBytes) as WireValue;
      } catch (e) {
        throw deinternError(
          `msgpack value decode failed at offset ${valStart}: ${(e as Error).message}`,
        );
      }
    }

    setNamed(result, name, value);
  }
  return result;
}

/** Read a msgpack map header length from `bytes` at `cursor.pos`. The
 * declared count is validated against the remaining bytes (each entry
 * needs at least a key and a value marker) so a hostile map32 count of
 * 2^32-1 is refused instead of silently underflowing to a negative loop
 * bound. */
function readMapLen(bytes: Uint8Array, cursor: { pos: number }): number {
  const marker = byteAt(bytes, cursor.pos++, 'map header');
  let count: number;
  if ((marker & 0xF0) === 0x80) {
    count = marker & 0x0F; // FixMap
  } else if (marker === 0xde) {
    count = u16beAt(bytes, cursor.pos, 'map16 count');
    cursor.pos += 2;
  } else if (marker === 0xdf) {
    count = u32beAt(bytes, cursor.pos, 'map32 count');
    cursor.pos += 4;
  } else {
    throw deinternError(`expected map marker, got 0x${marker.toString(16)}`);
  }
  const remaining = bytes.length - cursor.pos;
  if (!(count >= 0) || count * 2 > remaining) {
    throw deinternError(
      `map count ${count} exceeds the ${remaining} remaining bytes`,
    );
  }
  return count;
}

/** Check if a msgpack marker is a map marker. */
function isMapMarker(marker: number): boolean {
  return (marker & 0xF0) === 0x80 || marker === 0xde || marker === 0xdf;
}

/**
 * Skip a single msgpack value in `bytes` starting at `cursor.pos`,
 * advancing the cursor past the entire value (including nested structures).
 *
 * `depth` bounds the recursion: any value nesting deeper than
 * {@link MAX_DECODE_DEPTH} is refused with a typed error BEFORE recursing,
 * which also guarantees the value handed to `@msgpack/msgpack.decode()` by
 * the caller has already been fully validated within the bound.
 */
function skipMsgpackValue(bytes: Uint8Array, cursor: { pos: number }, depth: number): void {
  // Boundary wrapper: run the recursion, then validate that every branch
  // (including early-return scalar/fixstr/fixmap/fixarray paths) consumed
  // bytes within the record. Hostile length fields can push `cursor.pos`
  // past `bytes.length` (or make it NaN); both comparisons fail and are
  // refused with the typed error.
  const start = cursor.pos;
  skipMsgpackValueInner(bytes, cursor, depth);
  if (!(cursor.pos <= bytes.length)) {
    throw deinternError(
      `value overruns the record (end ${cursor.pos} > length ${bytes.length}, start ${start})`,
    );
  }
}

function skipMsgpackValueInner(bytes: Uint8Array, cursor: { pos: number }, depth: number): void {
  if (depth > MAX_DECODE_DEPTH) {
    throw deinternError(`msgpack value nesting exceeds the depth limit (${MAX_DECODE_DEPTH})`);
  }
  // `!(pos < len)` also catches a NaN position from a hostile length.
  if (!(cursor.pos < bytes.length)) {
    throw deinternError(`value truncated at offset ${cursor.pos}`);
  }
  const marker = bytes[cursor.pos++];

  // Positive fixint / negative fixint
  if (marker <= 0x7f || marker >= 0xe0) return;

  // FixStr (0xa0-0xbf)
  if ((marker & 0xe0) === 0xa0) {
    cursor.pos += marker & 0x1f;
    return;
  }

  // FixMap (0x80-0x8f)
  if ((marker & 0xf0) === 0x80) {
    const count = marker & 0x0f;
    for (let i = 0; i < count; i++) {
      skipMsgpackValue(bytes, cursor, depth + 1); // key
      skipMsgpackValue(bytes, cursor, depth + 1); // value
    }
    return;
  }

  // FixArray (0x90-0x9f)
  if ((marker & 0xf0) === 0x90) {
    const count = marker & 0x0f;
    for (let i = 0; i < count; i++) {
      skipMsgpackValue(bytes, cursor, depth + 1);
    }
    return;
  }

  switch (marker) {
    case 0xc0: // nil
    case 0xc2: // false
    case 0xc3: // true
      return;
    case 0xc4: // bin8
      cursor.pos += byteAt(bytes, cursor.pos, 'bin8 length') + 1;
      return;
    case 0xc5: // bin16
      cursor.pos += u16beAt(bytes, cursor.pos, 'bin16 length') + 2;
      return;
    case 0xc6: // bin32
      cursor.pos += u32beAt(bytes, cursor.pos, 'bin32 length') + 4;
      return;
    case 0xca: // float32
      cursor.pos += 4;
      return;
    case 0xcb: // float64
      cursor.pos += 8;
      return;
    case 0xcc: // uint8
      cursor.pos += 1;
      return;
    case 0xcd: // uint16
      cursor.pos += 2;
      return;
    case 0xce: // uint32
      cursor.pos += 4;
      return;
    case 0xcf: // uint64
      cursor.pos += 8;
      return;
    case 0xd0: // int8
      cursor.pos += 1;
      return;
    case 0xd1: // int16
      cursor.pos += 2;
      return;
    case 0xd2: // int32
      cursor.pos += 4;
      return;
    case 0xd3: // int64
      cursor.pos += 8;
      return;
    case 0xd9: // str8
      cursor.pos += byteAt(bytes, cursor.pos, 'str8 length') + 1;
      return;
    case 0xda: // str16
      cursor.pos += u16beAt(bytes, cursor.pos, 'str16 length') + 2;
      return;
    case 0xdb: // str32
      cursor.pos += u32beAt(bytes, cursor.pos, 'str32 length') + 4;
      return;
    case 0xdc: { // array16
      const count = u16beAt(bytes, cursor.pos, 'array16 count');
      cursor.pos += 2;
      for (let i = 0; i < count; i++) skipMsgpackValue(bytes, cursor, depth + 1);
      return;
    }
    case 0xdd: { // array32
      const count = u32beAt(bytes, cursor.pos, 'array32 count');
      cursor.pos += 4;
      for (let i = 0; i < count; i++) skipMsgpackValue(bytes, cursor, depth + 1);
      return;
    }
    case 0xde: { // map16
      const count = u16beAt(bytes, cursor.pos, 'map16 count');
      cursor.pos += 2;
      for (let i = 0; i < count; i++) {
        skipMsgpackValue(bytes, cursor, depth + 1);
        skipMsgpackValue(bytes, cursor, depth + 1);
      }
      return;
    }
    case 0xdf: { // map32
      const count = u32beAt(bytes, cursor.pos, 'map32 count');
      cursor.pos += 4;
      for (let i = 0; i < count; i++) {
        skipMsgpackValue(bytes, cursor, depth + 1);
        skipMsgpackValue(bytes, cursor, depth + 1);
      }
      return;
    }
    // fixext 1/2/4/8/16
    case 0xd4: cursor.pos += 2; return;
    case 0xd5: cursor.pos += 3; return;
    case 0xd6: cursor.pos += 5; return;
    case 0xd7: cursor.pos += 9; return;
    case 0xd8: cursor.pos += 17; return;
    // ext8/16/32
    case 0xc7: cursor.pos += byteAt(bytes, cursor.pos, 'ext8 length') + 2; return;
    case 0xc8: cursor.pos += u16beAt(bytes, cursor.pos, 'ext16 length') + 3; return;
    case 0xc9:
      cursor.pos += u32beAt(bytes, cursor.pos, 'ext32 length') + 5;
      return;
    default:
      throw deinternError(`unknown msgpack marker 0x${marker.toString(16)}`);
  }
}
