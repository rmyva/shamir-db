/**
 * The typed reply family 8 of the C4k `QueryRecord` adapter: the real
 * replication status (`crates/query/shamir-query-types/src/admin/types/
 * repl/seed_subscription/**`, report #2072 / lane s8a).
 *
 * Wire contract (verified against `read/tests/receipts/seed_status_tests.rs`
 * and the shared `typed-reply-seed-status-*` vector rows):
 * - `SeedSubscriptionLiveStatus`: `{0: subscriptions}` (unknown member
 *   indexes are skipped within the depth budget, lane #2618b; an empty list
 *   is the legitimate empty status);
 * - `SeedStatusRow`: EXTERNALLY TAGGED at the point that generated it — a
 *   one-entry map `{0: repository fields}` or `{1: catalogue fields}`;
 *   row tag 2+ is `invalid-identifier` (the shared bad-row-tag pin), a
 *   genuine non-unsigned tag (e.g. the string tag of the shared
 *   `seed-subscription-live-row-tag-string` pin) is `invalid-identifier`
 *   like the Rust `SeedRowTagVisitor` (`EXTERNAL_ENUM_INVALID_IDENTIFIER`),
 *   a second entry is `multiple-entries`;
 * - `SeedRepositoryLiveStatus`: the fixed 23-field map, declaration
 *   indexes 0-22, every key always present, absent facts PRESENT NIL
 *   (`c0`, decoded `null`); positions are `u64`-exact; `[u8; 16]`
 *   identities are numeric byte arrays (`Uint8Array`); the
 *   `installation_state` enum is the bare snake_case declaration index;
 * - `SeedCatalogueLiveStatus`: the raw ordered subscription record — the
 *   numeric projection maps the MODELLED keys onto contract indexes
 *   (`Top` 0-13, `Receipt` 0-6, `Destination` 0/1, `Identity` 0/1),
 *   preserving encountered key order; an unmodelled index, a nested
 *   index-map at a leaf position or a nested map inside a leaf array is
 *   the `decode` class. The catalogue row decodes to its NAMED record
 *   (string keys, insertion order preserved), so the re-encode reproduces
 *   the exact bytes.
 *
 * Decoded row shape (additive, this lane): each row carries a `rowKind`
 * discriminator — `'repository'` (the 23 fixed members) or `'catalogue'`
 * (the named record members) — followed by the members.
 */

import { MAX_SKIP_DEPTH } from '../../../../primitives/reader.js';
import type { StrictReader } from '../../../../primitives/reader.js';
import { WireStrictError } from '../../../../primitives/errors.js';
import type { WireWriter } from '../../../../primitives/writer.js';
import { normalizeInt } from '../../../../root/common.js';
import {
  decodeError, invalidIdentifier, readFieldMap, readSignedI64, writeFieldMap,
  type ReplyField,
} from '../typed-reply-shared.js';

export const INSTALLATION_STATE_NAMES: readonly string[] = [
  'ordinary', 'installing', 'complete',
];

const IDENTITY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'lineage_id', kind: 'checksum16', req: true },
  { index: 1, wire: 'history_epoch', kind: 'u64', req: true },
];

// Declaration order IS the wire order of `SeedRepositoryLiveStatus`; every
// member is always written (absent facts are present-nil `c0`).
const REPOSITORY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'db', kind: 'string', req: true },
  { index: 1, wire: 'repo', kind: 'string', req: true },
  { index: 2, wire: 'name', kind: 'string', req: true },
  { index: 3, wire: 'state', kind: 'string', req: true },
  { index: 4, wire: 'subscription_state', kind: 'string', req: true },
  { index: 5, wire: 'status_message', kind: 'optStr', req: false, nilWhenAbsent: true },
  { index: 6, wire: 'last_terminal_reason', kind: 'optStr', req: false, nilWhenAbsent: true },
  { index: 7, wire: 'recorded_identity', kind: { optionalStruct: IDENTITY_FIELDS }, req: false, nilWhenAbsent: true },
  { index: 8, wire: 'observed_identity', kind: { optionalStruct: IDENTITY_FIELDS }, req: false, nilWhenAbsent: true },
  { index: 9, wire: 'upstream_bookmark', kind: 'optU64', req: false, nilWhenAbsent: true },
  { index: 10, wire: 'next_pull_version', kind: 'optU64', req: false, nilWhenAbsent: true },
  { index: 11, wire: 'local_consistent_version', kind: 'optU64', req: false, nilWhenAbsent: true },
  { index: 12, wire: 'certified_gap_first', kind: 'optU64', req: false, nilWhenAbsent: true },
  { index: 13, wire: 'certified_gap_through', kind: 'optU64', req: false, nilWhenAbsent: true },
  { index: 14, wire: 'artifact_digest', kind: 'optStr', req: false, nilWhenAbsent: true },
  { index: 15, wire: 'source_db', kind: 'optStr', req: false, nilWhenAbsent: true },
  { index: 16, wire: 'source_repo', kind: 'optStr', req: false, nilWhenAbsent: true },
  { index: 17, wire: 'source_lineage_id', kind: 'optChecksum16', req: false, nilWhenAbsent: true },
  { index: 18, wire: 'source_history_epoch', kind: 'optU64', req: false, nilWhenAbsent: true },
  { index: 19, wire: 'seed_source_version', kind: 'optU64', req: false, nilWhenAbsent: true },
  { index: 20, wire: 'local_baseline_version', kind: 'optU64', req: false, nilWhenAbsent: true },
  { index: 21, wire: 'schema_digest', kind: 'optStr', req: false, nilWhenAbsent: true },
  { index: 22, wire: 'installation_state', kind: { bareNames: INSTALLATION_STATE_NAMES }, req: true },
];

// ── the catalogue modelled-key tables (catalogue_row.rs FieldTable) ──

const CATALOGUE_TOP_KEYS: readonly string[] = [
  'name', 'upstream', 'publication', 'profile', 'binding_version',
  'binding_generation', 'binding_destinations', 'state', 'seed_receipt',
  'resync_from_receipt', 'quarantined', 'last_terminal_reason',
  'status_message', 'seed_resume_validated',
];

const CATALOGUE_RECEIPT_KEYS: readonly string[] = [
  'artifact_digest', 'source_db', 'source_repo', 'source_identity',
  'schema_digest', 'source_version', 'local_baseline',
];

const CATALOGUE_DESTINATION_KEYS: readonly string[] = ['db', 'repo'];

const CATALOGUE_IDENTITY_KEYS: readonly string[] = ['lineage_id', 'history_epoch'];

/** The modelled child table of a mapped catalogue member, if any. */
function catalogueChild(table: readonly string[], index: number): readonly string[] | null {
  if (table === CATALOGUE_TOP_KEYS) {
    if (index === 6) return CATALOGUE_DESTINATION_KEYS;
    if (index === 8 || index === 9) return CATALOGUE_RECEIPT_KEYS;
    return null;
  }
  if (table === CATALOGUE_RECEIPT_KEYS && index === 3) return CATALOGUE_IDENTITY_KEYS;
  return null;
}

function isStringMarker(marker: number): boolean {
  return (marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda
    || marker === 0xdb;
}

function isUnsignedMarker(marker: number): boolean {
  return (marker >= 0x00 && marker <= 0x7f) || marker === 0xcc || marker === 0xcd
    || marker === 0xce || marker === 0xcf;
}

/** One catalogue scalar leaf: null, bool, int (number | bigint), float,
 * string, bin — or the integral-float `{f64: n}` form so a float leaf with
 * an integral value still re-encodes as the float marker. */
type CatalogueLeaf = null | boolean | number | bigint | string | Uint8Array
  | { readonly f64: number };

function readCatalogueLeaf(reader: StrictReader, what: string): CatalogueLeaf | readonly CatalogueLeaf[] {
  const marker = reader.peekByte();
  if (marker === undefined) {
    throw decodeError('MessagePack input ended early');
  }
  if (marker === 0xc0) {
    reader.readNil();
    return null;
  }
  if (marker === 0xc2 || marker === 0xc3) return reader.readBool();
  if (marker === 0xcb) return reader.readF64();
  if (isStringMarker(marker)) return reader.readStr();
  if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) return reader.readBin();
  if (isUnsignedMarker(marker)) return normalizeInt(reader.readU64());
  if ((marker >= 0xe0 && marker <= 0xff) || marker === 0xd0 || marker === 0xd1
    || marker === 0xd2 || marker === 0xd3) {
    return normalizeInt(readSignedI64(reader));
  }
  if ((marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd) {
    const count = reader.readArrayHeader();
    const items: CatalogueLeaf[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(readCatalogueLeaf(reader, `${what}[${i}]`) as CatalogueLeaf);
    }
    return items;
  }
  throw decodeError(`${what}: a catalogue numeric leaf must be a scalar or a scalar array`);
}

function writeCatalogueLeaf(writer: WireWriter, value: unknown): void {
  if (value === null) {
    writer.writeNil();
    return;
  }
  if (typeof value === 'boolean') {
    writer.writeBool(value);
    return;
  }
  if (typeof value === 'number' || typeof value === 'bigint') {
    if (value < 0) {
      writer.writeSigned(value);
    } else {
      writer.writeUnsigned(value);
    }
    return;
  }
  if (typeof value === 'object' && value !== null && 'f64' in (value as Record<string, unknown>)
    && typeof (value as Record<string, unknown>)['f64'] === 'number') {
    writer.writeF64((value as { f64: number }).f64);
    return;
  }
  if (typeof value === 'string') {
    writer.writeStr(value);
    return;
  }
  if (value instanceof Uint8Array) {
    writer.writeBin(value);
    return;
  }
  throw new TypeError('QueryRecord catalogue row leaf requires a scalar');
}

function readCatalogueMap(reader: StrictReader, table: readonly string[], what: string, depth: number): Record<string, unknown> {
  if (depth <= 0) throw decodeError('nested slice depth budget exceeded');
  const count = reader.readMapHeader();
  const out: Record<string, unknown> = {};
  for (let entry = 0; entry < count; entry += 1) {
    const key = reader.readIdentifier(`${what} contract index`);
    if (typeof key !== 'number' || !Number.isSafeInteger(key) || key < 0) {
      throw decodeError(`${what} denies the contract index ${String(key)}`);
    }
    const name = table[key];
    if (name === undefined) {
      throw decodeError(`${what} has no modelled key for contract index ${key}`);
    }
    if (name in out) {
      throw decodeError(`${what} duplicate contract index ${key}`);
    }
    const child = catalogueChild(table, key);
    if (child === CATALOGUE_DESTINATION_KEYS) {
      const itemCount = reader.readArrayHeader();
      const items: Record<string, unknown>[] = [];
      for (let i = 0; i < itemCount; i += 1) {
        items.push(readCatalogueMap(reader, CATALOGUE_DESTINATION_KEYS, `${name}[${i}]`, depth - 1));
      }
      out[name] = items;
      continue;
    }
    if (child !== null) {
      out[name] = readCatalogueMap(reader, child, name, depth - 1);
      continue;
    }
    out[name] = readCatalogueLeaf(reader, name);
  }
  return out;
}

function writeCatalogueMap(writer: WireWriter, table: readonly string[], value: unknown, depth: number): void {
  if (depth <= 0) throw decodeError('nested slice depth budget exceeded');
  if (typeof value !== 'object' || value === null) {
    throw new TypeError('QueryRecord catalogue row requires an object named-form record');
  }
  const record = value as Record<string, unknown>;
  const keys = Object.keys(record);
  writer.writeMapHeader(keys.length);
  for (const name of keys) {
    const index = table.indexOf(name);
    if (index < 0) {
      throw new TypeError(`QueryRecord catalogue row denies the unmodelled key "${name}"`);
    }
    writer.writeUnsigned(index);
    const raw = record[name];
    if (catalogueChild(table, index) === CATALOGUE_DESTINATION_KEYS) {
      if (!Array.isArray(raw)) {
        throw new TypeError(`QueryRecord catalogue row requires "${name}" to be an array`);
      }
      writer.writeArrayHeader(raw.length);
      for (const item of raw) writeCatalogueMap(writer, CATALOGUE_DESTINATION_KEYS, item, depth - 1);
      continue;
    }
    const child = catalogueChild(table, index);
    if (child !== null) {
      writeCatalogueMap(writer, child, raw, depth - 1);
      continue;
    }
    if (Array.isArray(raw)) {
      writer.writeArrayHeader(raw.length);
      for (const item of raw) writeCatalogueLeaf(writer, item);
      continue;
    }
    writeCatalogueLeaf(writer, raw);
  }
}

/** One status row: the externally tagged `{0: repository | 1: catalogue}`
 * one-entry map. Tag 2+ and every non-unsigned tag (e.g. the string tag of
 * the shared `seed-subscription-live-row-tag-string` pin) are the
 * `invalid-identifier` class, like the Rust `SeedRowTagVisitor`
 * (`EXTERNAL_ENUM_INVALID_IDENTIFIER`); a second entry is
 * `multiple-entries`. */
function readStatusRow(reader: StrictReader, depth: number): Record<string, unknown> {
  let count: number;
  try {
    count = reader.readMapHeader();
  } catch {
    throw decodeError('a status row must be a one-entry tag map');
  }
  if (count === 0) {
    throw decodeError('a status row must be a one-entry tag map, not an empty map');
  }
  const keyMarker = reader.peekByte();
  if (keyMarker === undefined) {
    throw decodeError('MessagePack input ended early');
  }
  let tag: number;
  if (isUnsignedMarker(keyMarker)) {
    tag = Number(reader.readU64());
    if (tag !== 0 && tag !== 1) {
      throw invalidIdentifier(`no status row owns the tag ${tag}`);
    }
  } else {
    // The string-tag pin (seed-subscription-live-row-tag-string, re-pinned
    // by the registry lane e5174a31b to `81a130c0` /
    // `invalid-identifier`) and every other non-unsigned marker fail the
    // external-enum identifier site like the Rust `SeedRowTagVisitor`
    // (`EXTERNAL_ENUM_INVALID_IDENTIFIER`).
    reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord status row tag');
    throw invalidIdentifier('a status row tag must be an unsigned contract tag');
  }
  const row = tag === 0
    ? { rowKind: 'repository', ...readFieldMap(reader, REPOSITORY_FIELDS, 'status row 0', depth - 1) }
    : { rowKind: 'catalogue', ...readCatalogueMap(reader, CATALOGUE_TOP_KEYS, 'catalogue row', depth - 1) };
  if (count > 1) {
    for (let i = 1; i < count; i += 1) {
      reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord status row envelope');
      reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord status row envelope');
    }
    throw new WireStrictError(
      'multiple-entries',
      'QueryRecord: status row must contain exactly one entry',
    );
  }
  return row;
}

/**
 * Standalone `SeedRepositoryLiveStatus` row reader (the shared
 * `SeedRepositoryLiveStatus`-family vector rows): the fixed 23-field
 * declaration-order map, decoded exactly like the typed reply 8 row body.
 */
export function readRepositoryLiveStatus(reader: StrictReader, depth: number): Record<string, unknown> {
  return { rowKind: 'repository', ...readFieldMap(reader, REPOSITORY_FIELDS, 'repository status', depth) };
}

/**
 * Standalone `SeedCatalogueLiveStatus` row reader (the shared
 * `SeedCatalogueLiveStatus`-family vector rows): the raw ordered
 * subscription record over the modelled contract-index tables.
 */
export function readCatalogueLiveStatus(reader: StrictReader, depth: number): Record<string, unknown> {
  return { rowKind: 'catalogue', ...readCatalogueMap(reader, CATALOGUE_TOP_KEYS, 'catalogue status', depth) };
}

function writeStatusRow(writer: WireWriter, value: unknown, depth: number): void {
  if (typeof value !== 'object' || value === null) {
    throw new TypeError('QueryRecord status row requires an object');
  }
  const row = value as Record<string, unknown>;
  const kind = row['rowKind'];
  if (kind !== 'repository' && kind !== 'catalogue') {
    throw new TypeError('QueryRecord status row requires a "rowKind" discriminator');
  }
  writer.writeMapHeader(1);
  writer.writeUnsigned(kind === 'repository' ? 0 : 1);
  if (kind === 'repository') {
    writeFieldMap(writer, REPOSITORY_FIELDS, row, depth - 1);
  } else {
    const record: Record<string, unknown> = { ...row };
    delete record['rowKind'];
    writeCatalogueMap(writer, CATALOGUE_TOP_KEYS, record, depth - 1);
  }
}

/** Read the seed-status payload (reply id 8) after the envelope id was
 * consumed; returns the full `{typedReply: 8, subscriptions: [...]}`. */
export function readSeedStatusReply(reader: StrictReader, depth: number): Record<string, unknown> {
  // Mirror of readFieldMap: the family's payload map consumes `depth`.
  if (depth <= 0) throw decodeError('nested slice depth budget exceeded');
  const count = reader.readMapHeader();
  let rows: unknown;
  let seen = false;
  // Lane #2618(b): a success reply may gain optional members within one
  // query-version major — an unknown member index is SKIPPED (every value
  // nested inside it with it); a duplicated index, known or unknown, stays
  // the `decode` refusal (readFieldMap semantics).
  const unknownSeen = new Set<number>();
  for (let entry = 0; entry < count; entry += 1) {
    const key = reader.readIdentifier('typed reply 8 member id');
    if (typeof key !== 'number' || !Number.isSafeInteger(key) || key < 0) {
      throw decodeError(`typed reply 8 denies the member index ${String(key)}`);
    }
    if (key !== 0) {
      if (key > 0xff) {
        // The Rust visitor keys are unsigned bytes: an out-of-range member
        // index is the `decode` refusal, never a skippable unknown member.
        throw decodeError(`typed reply 8 member index ${key} is out of range`);
      }
      if (unknownSeen.has(key)) throw decodeError(`typed reply 8 duplicate member index ${key}`);
      unknownSeen.add(key);
      reader.skipUnknownValue('typed reply 8');
      continue;
    }
    if (seen) throw decodeError('typed reply 8 duplicate member index 0');
    seen = true;
    const itemCount = reader.readArrayHeader();
    const items: Record<string, unknown>[] = [];
    for (let i = 0; i < itemCount; i += 1) {
      // Every physical container costs one level: the payload map consumes
      // `depth`, the subscriptions array `depth - 1`, and each row tag map
      // sits at `depth - 2` (`readStatusRow`'s parameter is its row-tag-map
      // level; it already reads the row body at `param - 1`).
      items.push(readStatusRow(reader, depth - 2));
    }
    rows = items;
  }
  if (!seen) {
    throw decodeError('typed reply 8 missing required member "subscriptions"');
  }
  return { typedReply: 8, subscriptions: rows };
}

/** Write the seed-status payload (reply id 8); the envelope header
 * `{8: ...}` is written by the caller. */
export function writeSeedStatusReply(writer: WireWriter, payload: Record<string, unknown>, depth: number): void {
  const rows = payload['subscriptions'];
  if (!Array.isArray(rows)) {
    throw new TypeError('QueryRecord seed-status reply requires a "subscriptions" array');
  }
  writer.writeMapHeader(1);
  writer.writeUnsigned(0);
  writer.writeArrayHeader(rows.length);
  // Mirror of the read side: the subscriptions array consumes `depth - 1`,
  // each row tag map sits at `depth - 2`.
  for (const row of rows) writeStatusRow(writer, row, depth - 2);
}
