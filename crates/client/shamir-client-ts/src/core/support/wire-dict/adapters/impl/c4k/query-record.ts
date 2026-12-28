/**
 * The `QueryRecord` adapter (round C4k): the hand-written read-result record
 * terminal (`src/read/core/query_record.rs`), in WIRE mode. The numeric wire
 * knows only the unsigned-tag envelopes of the wire-mode `visit_map`:
 * - ids 0/1/2/4/5/6/7/8/13/18/21/25 are the typed reply records
 *   (`typed_reply_record`; 21 is the DictionaryReceipt of interner_ops.rs);
 * - tags 22/23/24 are the numeric rows (`numeric_record`: 22 full BIN DVal
 *   map, 23 projection slot map, 24 non-map DVal; payload `{0: value,
 *   1?: id}`); every other unsigned id is `invalid-identifier`, and a
 *   signed/string/second key, a bare scalar/array/bin value or an empty map
 *   is the `decode` class — the bare Direct/Inserted/IdBytes forms have no
 *   numeric encoding any more.
 *
 * Round wn8 + the 0/1/2/4/8 family (task #454, `typed_reply_record` + the
 * `QueryRecordMapKey` visitor): in wire mode a map whose FIRST key is an
 * UNSIGNED identifier is the typed reply record slot `{reply_type_id:
 * payload}` (`TypedReplyDto::deserialize`), NOT a `Direct(QueryValue)` map:
 * - id 3 (the reserved seed-repository status) and every other unsigned id
 *   are `invalid-identifier` (`ReplyTypeIdVisitor::visit_id`);
 * - ids 0/1/2 (the export receipts, `export-receipt-reply.ts`), 4 (the
 *   changes-since response, `changes-since-reply.ts`) and 8 (the real
 *   replication status, `seed-status-reply.ts`) carry their family codecs
 *   beside the ids 5/6/7 schema-migration apply/plan/status results —
 *   every payload decoded member-by-member per the numeric goldens
 *   (`query_record_unit_tests.rs`, `seed_status_tests.rs`, the shared
 *   `queryrecord-typed-*` / `typed-reply-seed-status-*` vector rows);
 *   a scalar payload at any struct family site (e.g. `{4: nil}`) is the
 *   `decode` class, never an unknown identifier;
 * - a second envelope entry is `multiple-entries`.
 *
 * Exact golden literals (`converted/read_side/core/query_record_tests.rs`):
 * - `Direct(Int(7))` = `0x07`, `Null` = `0xc0`, `Str("x")` = `a1 "x"`,
 *   `F64(2.0)` = `cb` + 8 bytes, `List([Null])` = `91 c0`,
 *   `Map({"a": 1})` = `81 a1 "a" 01` (six round-trip slots);
 * - `Direct(Bin([1, 2]))` = `c4 02 01 02` encode-only; the same bytes
 *   decode to `IdBytes([1, 2])` (bin routing test).
 * Big, Dec and Set stay unpinned (no sourced golden exists for their
 * encoder output, query_record_tests.rs header) — enumerated, not silently
 * skipped. The `record` ROOT variant is OUT of THIS adapter's scope: it
 * rides the root DbResponse codec (cursor_roots_tests.rs RECORD_NUMERIC =
 * `81 1b 81 00 07` pins its exact bytes), not the QueryRecord terminal.
 *
 * Named-form TS value: the `QueryValue` tree of `../c4j/query-value.js` for
 * `Direct`/`Inserted` (the `InsertedRecord` top-level sort is the encoder
 * site's own rule and is NOT applied here), a raw `Uint8Array` for
 * `IdBytes`, or `{ typedReply: <id>, ...members }` for the typed reply
 * slots (checksum members as `Uint8Array`, enums as their wire names,
 * skipped members as `null` / absent; the ID 8 rows carry the `rowKind`
 * discriminator of `seed-status-reply.ts`).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH } from '../../../primitives/reader.js';
import { normalizeInt } from '../../../root/common.js';
import { StrictReader, type WireValue } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';
import { writeQueryValueTree } from '../c4j/query-value.js';
import {
  decodeError, invalidIdentifier, readFieldMap, writeFieldMap, readUnsignedId,
  isUnsignedMarker, isSignedMarker, isArrayMarker,
} from './typed-reply-shared.js';
import {
  readExportReply, writeExportReply,
  readListSubscriptionsReply, writeListSubscriptionsReply,
  readListPublicationsReply, writeListPublicationsReply,
  readRepoReceiptReply, writeRepoReceiptReply,
  readAccessTreeReply, writeAccessTreeReply,
  readBackupReceiptReply, writeBackupReceiptReply,
  readFunctionValidatorReply, writeFunctionValidatorReply,
  readBufferConfigReply, writeBufferConfigReply,
  readListDirectoryReply, writeListDirectoryReply,
} from './export-receipt-reply.js';
import { readChangesSinceReply, writeChangesSinceReply } from './replies/changes-since-reply.js';
import { readSeedStatusReply, writeSeedStatusReply } from './replies/seed-status-reply.js';
import { MIGRATION_REPLY_FIELDS } from './replies/migration-fields.js';
import {
  DESCRIBE_TABLE_FIELDS, readListIndexesReceipt, writeListIndexesReceipt,
  readSchemaReceipt, writeSchemaReceipt,
} from './replies/schema-replies.js';

/** The numeric reply ids of `ReplyTypeId` (typed_reply_id_decode.rs):
 * 0/1/2 export receipts, 3 reserved (refused), 4 changes-since, 5/6/7
 * schema-migration results, 8 seed-repository status, 11 list-subscriptions,
 * 12 list-publications, 13 list-indexes, 14 reserved (refused), 15 repo
 * receipt, 16 access receipt (tree + chmod/chown/chgrp acks), 17
 * function/validator receipt, 18 schema-receipt, 19 reserved (refused), 20
 * buffer config, 21 dictionary receipt, 25 describe-table, 26 list
 * directory, 27 backup receipt (start/status/cancel). Tags 22/23/24 are
 * numeric row tags, never reply ids. */
export const TYPED_REPLY_IDS: readonly number[] = [
  0, 1, 2, 4, 5, 6, 7, 8, 11, 12, 13, 15, 16, 17, 18, 20, 21, 25, 26, 27,
];

function isTypedReplyId(id: number): boolean {
  return TYPED_REPLY_IDS.includes(id);
}

// ── reply id 21 (`interner_ops.rs` DictionaryReceipt) ───────────────────────

// Caps of `quota.rs` / `interner_ops.rs` (member-3 payload checks).
const DICT_KIND_DUMP = 60;
const DICT_KIND_TOUCH = 61;
const INC_BYTES = 16;
const MAX_REPLY_DICTIONARY_ENTRIES = 1 << 20;
const MAX_REGISTRATION_NAME_BYTES = 256;
const MAX_REGISTRATION_NAMES_PER_REQUEST = 256;

/**
 * Reply record 21 named form: the typed-reply envelope with the RAW numeric
 * member keys `{typedReply: 21, '0': kind, '1': Inc, '2': W|high,
 * '3': entries|ids}` — the exact shape `parseDictionaryReceipt`
 * (`core/support/dictionary/dictionary-execute.ts`) and the client transport
 * consume, and byte-exactly re-encodable (members written 0,1,2,3 in order).
 * Member 0 is 60 (dump: member 3 = `[F, name]` pairs, strictly ascending
 * nonzero ids, bijective names) or 61 (touch: member 3 = minted ids in
 * request order, nonzero); the Rust caps of `interner_ops.rs` 60-86/460-468
 * are enforced on decode.
 */
type DictionaryReceiptValue = Record<string, unknown>;

function readDictionaryReceipt(reader: StrictReader, depth: number): DictionaryReceiptValue {
  if (depth <= 0) throw decodeError('nested slice depth budget exceeded');
  const count = reader.readMapHeader();
  const members: Record<string, unknown> = {};
  let kindSeen = false;
  let incSeen = false;
  let cursorSeen = false;
  let payloadSeen = false;
  // Lane #2618(b): a success reply may gain optional members within one
  // query-version major — an unknown member id is SKIPPED (every value
  // nested inside it with it); a duplicated id, known or unknown, stays
  // the `decode` refusal (readFieldMap semantics).
  const unknownSeen = new Set<number>();
  for (let i = 0; i < count; i += 1) {
    const id = reader.readIdentifier('dictionary receipt member id');
    if (typeof id !== 'number' || id < 0) {
      throw decodeError(`dictionary receipt has no member id ${id}`);
    }
    if (id > 3) {
      if (id > 0xff) {
        // The Rust visitor keys are `UnsignedU8`: an out-of-u8 member id is
        // the `decode` refusal, never a skippable unknown member.
        throw decodeError(`dictionary receipt member id ${id} is out of u8 range`);
      }
      if (unknownSeen.has(id)) throw decodeError(`duplicate dictionary receipt member id ${id}`);
      unknownSeen.add(id);
      reader.skipUnknownValue('dictionary receipt');
      continue;
    }
    const key = String(id);
    if (key in members) throw decodeError(`duplicate dictionary receipt member id ${id}`);
    if (id === 0) {
      kindSeen = true;
      const raw = reader.readU64();
      if (raw !== BigInt(DICT_KIND_DUMP) && raw !== BigInt(DICT_KIND_TOUCH)) {
        throw decodeError(`dictionary receipt kind must be 60 or 61, got ${raw}`);
      }
      members[key] = Number(raw);
    } else if (id === 1) {
      incSeen = true;
      const bin = reader.readBin();
      if (bin.length !== INC_BYTES) {
        throw decodeError(`dictionary receipt incarnation must be ${INC_BYTES} bytes, got ${bin.length}`);
      }
      members[key] = bin;
    } else if (id === 2) {
      cursorSeen = true;
      members[key] = reader.readU64();
    } else {
      if (!kindSeen) {
        throw decodeError('dictionary reply member 0 (kind) must precede member 3');
      }
      payloadSeen = true;
      const length = reader.readArrayHeader();
      if (members['0'] === DICT_KIND_DUMP) {
        if (length > MAX_REPLY_DICTIONARY_ENTRIES) {
          throw decodeError('dictionary reply exceeds the entry cap (member 3)');
        }
        const entries: [number | bigint, string][] = [];
        let previous = 0;
        const names = new Set<string>();
        for (let e = 0; e < length; e += 1) {
          const pairCount = reader.readArrayHeader();
          if (pairCount !== 2) throw decodeError('dictionary dump entry must be an [F, name] pair');
          const entryId = reader.readU64();
          if (entryId <= 0n) throw decodeError('dictionary entry id must be nonzero (member 3)');
          if (Number(entryId) <= previous) {
            throw decodeError('dictionary entries must be strictly ascending by id, no duplicates (member 3)');
          }
          previous = Number(entryId);
          const name = reader.readStr();
          if (name.length === 0 || name.length > MAX_REGISTRATION_NAME_BYTES) {
            throw decodeError(`dictionary entry name must be 1..=${MAX_REGISTRATION_NAME_BYTES} bytes (member 3)`);
          }
          if (names.has(name)) {
            throw decodeError('dictionary reply must be a bijection: duplicate name (member 3)');
          }
          names.add(name);
          entries.push([entryId, name]);
        }
        members[key] = entries;
      } else {
        if (length > MAX_REGISTRATION_NAMES_PER_REQUEST) {
          throw decodeError('dictionary touch reply exceeds the per-request id cap (member 3)');
        }
        const ids: (number | bigint)[] = [];
        for (let e = 0; e < length; e += 1) {
          const minted = reader.readU64();
          if (minted <= 0n) throw decodeError('dictionary touch reply ids must be nonzero (member 3)');
          ids.push(minted);
        }
        members[key] = ids;
      }
    }
  }
  if (!kindSeen) throw decodeError('dictionary reply requires member 0: kind');
  if (!incSeen) throw decodeError('dictionary reply requires member 1: Inc');
  if (!cursorSeen) throw decodeError('dictionary reply requires member 2: watermark');
  if (!payloadSeen) throw decodeError('dictionary reply requires member 3: entries|ids');
  return { typedReply: 21, ...members };
}

function writeDictionaryReceipt(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  if (depth <= 0) throw new TypeError('QueryRecord: nested slice depth budget exceeded');
  const kind = value['0'];
  const incarnation = value['1'];
  const cursor = value['2'];
  const payload = value['3'];
  if ((kind !== DICT_KIND_DUMP && kind !== DICT_KIND_TOUCH)
    || !(incarnation instanceof Uint8Array) || incarnation.length !== INC_BYTES
    || (typeof cursor !== 'number' && typeof cursor !== 'bigint')
    || !Array.isArray(payload)) {
    throw new TypeError('dictionary receipt requires members 0 (60|61), 1 (16-byte Inc), 2 (u64) and 3 (payload)');
  }
  writer.writeMapHeader(4);
  writer.writeUnsigned(0);
  writer.writeUnsigned(kind as number);
  writer.writeUnsigned(1);
  writer.writeBin(incarnation);
  writer.writeUnsigned(2);
  writer.writeUnsigned(cursor as number | bigint);
  writer.writeUnsigned(3);
  if (kind === DICT_KIND_DUMP) {
    writer.writeArrayHeader(payload.length);
    for (const entry of payload as unknown[]) {
      if (!Array.isArray(entry) || entry.length !== 2) {
        throw new TypeError('dictionary dump entry must be an [F, name] pair');
      }
      writer.writeArrayHeader(2);
      writer.writeUnsigned(entry[0] as number | bigint);
      writer.writeStr(entry[1] as string);
    }
  } else {
    writer.writeArrayHeader(payload.length);
    for (const minted of payload as unknown[]) {
      writer.writeUnsigned(minted as number | bigint);
    }
  }
}

// ── the numeric row tags 22/23/24 (`query_record.rs` numeric_record) ────────

const NUMERIC_ROW_FULL = 22;
const NUMERIC_ROW_PROJECTION = 23;
const NUMERIC_ROW_RESULT = 24;
const OPERAND_EXTENSION_TAG = 1;
const REFLECTIVE_KEY_EXTENSION_TAG = 2;
const DVAL_MAX_DECODE_DEPTH = 64;

/** One reflective-key named leaf: `{reflectiveKey: {scope, field}}`. */
export interface ReflectiveKeyValue {
  readonly reflectiveKey: { readonly scope: number | bigint; readonly field: number | bigint };
}

function isRowMapValue(value: unknown): value is { entries: { key: unknown; value: unknown }[] } {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    && Array.isArray((value as { entries?: unknown }).entries);
}

/** Encode one canonical reflective-key EXT payload and compare it with the
 * wire bytes: the payload must be the exact array2 `[scope, field]` frame
 * (`query_record.rs` reflective canonical check). */
function reflectivePayload(scope: number | bigint, field: number | bigint): Uint8Array {
  const writer = new WireWriter();
  writer.writeArrayHeader(2);
  writer.writeUnsigned(scope);
  writer.writeUnsigned(field);
  return writer.finish();
}

/** One row-value `DVal` (`query_record.rs` valid_row_dval subset): literal
 * scalars/arrays/maps plus the reflective-key EXT; the executable EXT and
 * every other ext type are the `decode` class. Map keys are canonical `K(F)`
 * field-key BINs (1/2/4/8-byte LE, nonzero), duplicates refused. */
function readRowDVal(reader: StrictReader, what: string, depth: number): unknown {
  if (depth > DVAL_MAX_DECODE_DEPTH) throw decodeError(`${what}: DVal nesting exceeds maximum decode depth`);
  const marker = reader.peekByte();
  if (marker === undefined) throw decodeError(`${what}: MessagePack input ended early`);
  if (marker === 0xc0) { reader.readNil(); return null; }
  if (marker === 0xc2 || marker === 0xc3) return reader.readBool();
  if (marker <= 0x7f || marker >= 0xe0 || marker === 0xcc || marker === 0xcd
    || marker === 0xce || marker === 0xcf || (marker >= 0xd0 && marker <= 0xd3)) {
    return normalizeInt(reader.readI64());
  }
  if (marker === 0xca || marker === 0xcb) return { f64: reader.readF64() };
  if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) return reader.readBin();
  if ((marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda || marker === 0xdb) {
    return reader.readStr();
  }
  if ((marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd) {
    const count = reader.readArrayHeader();
    const items: unknown[] = [];
    for (let i = 0; i < count; i += 1) items.push(readRowDVal(reader, what, depth + 1));
    return items;
  }
  if ((marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf) {
    const count = reader.readMapHeader();
    const entries: { key: bigint; value: unknown }[] = [];
    const seen = new Set<bigint>();
    for (let i = 0; i < count; i += 1) {
      const keyMarker = reader.peekByte();
      if (keyMarker === undefined || keyMarker < 0xc4 || keyMarker > 0xc6) {
        throw decodeError(`${what}: document field key is not a BIN value`);
      }
      const keyBytes = reader.readBin();
      if (keyBytes.length !== 1 && keyBytes.length !== 2 && keyBytes.length !== 4 && keyBytes.length !== 8) {
        throw decodeError(`${what}: document field key has invalid width`);
      }
      let id = 0n;
      for (let byte = keyBytes.length - 1; byte >= 0; byte -= 1) {
        id = (id << 8n) | BigInt(keyBytes[byte]!);
      }
      if (id === 0n) throw decodeError(`${what}: document field id must be nonzero`);
      if (seen.has(id)) throw decodeError(`${what}: duplicate document field id`);
      seen.add(id);
      entries.push({ key: id, value: readRowDVal(reader, what, depth + 1) });
    }
    return { entries };
  }
  if ((marker >= 0xd4 && marker <= 0xd8) || marker === 0xc7 || marker === 0xc8 || marker === 0xc9) {
    let ext: { extType: number; data: Uint8Array };
    try {
      ext = reader.readExt(new Set([OPERAND_EXTENSION_TAG, REFLECTIVE_KEY_EXTENSION_TAG]));
    } catch (error) {
      // Rust: a wrong/unknown ext tag is the serde invalid-type `decode`
      // class (`unexpected DVal extension tag`), never invalid-shape.
      if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
        throw decodeError(`${what}: unexpected DVal extension tag`);
      }
      throw error;
    }
    if (ext.extType === REFLECTIVE_KEY_EXTENSION_TAG) {
      const inner = new StrictReader(ext.data);
      const pairCount = inner.readArrayHeader();
      if (pairCount !== 2) throw decodeError(`${what}: reflective key payload must be a [scope, field] pair`);
      const scope = inner.readU64();
      const field = inner.readU64();
      inner.finish();
      const canonical = reflectivePayload(scope, field);
      if (canonical.length !== ext.data.length || canonical.some((byte, i) => byte !== ext.data[i])) {
        throw decodeError(`${what}: reflective key payload is not canonically encoded`);
      }
      const normalize = (raw: bigint): number | bigint => raw <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(raw) : raw;
      return { reflectiveKey: { scope: normalize(scope), field: normalize(field) } };
    }
    if (ext.extType === OPERAND_EXTENSION_TAG) {
      throw decodeError(`${what}: write operand is not valid in a row value`);
    }
    throw decodeError(`${what}: unexpected DVal extension tag ${ext.extType}`);
  }
  throw decodeError(`${what}: unsupported MessagePack marker in a row value`);
}

function writeRowDVal(writer: WireWriter, value: unknown, depth: number): void {
  if (depth > DVAL_MAX_DECODE_DEPTH) throw new TypeError(`${'DVal'}: nesting exceeds maximum decode depth`);
  if (value === null || value === undefined) { writer.writeNil(); return; }
  if (typeof value === 'boolean') { writer.writeBool(value); return; }
  if (typeof value === 'number' || typeof value === 'bigint') { writer.writeSigned(value); return; }
  if (typeof value === 'object' && value !== null && 'f64' in (value as Record<string, unknown>)
    && !(value instanceof Uint8Array)) {
    writer.writeF64((value as { f64: number }).f64);
    return;
  }
  if (value instanceof Uint8Array) { writer.writeBin(value); return; }
  if (typeof value === 'string') { writer.writeStr(value); return; }
  if (Array.isArray(value)) {
    writer.writeArrayHeader(value.length);
    for (const item of value) writeRowDVal(writer, item, depth + 1);
    return;
  }
  const record = value as Record<string, unknown>;
  if (record['reflectiveKey'] !== undefined) {
    const inner = record['reflectiveKey'] as Record<string, unknown>;
    const scope = inner['scope'];
    const field = inner['field'];
    if ((typeof scope !== 'number' && typeof scope !== 'bigint')
      || (typeof field !== 'number' && typeof field !== 'bigint')) {
      throw new TypeError('reflective key requires numeric scope and field');
    }
    writer.writeExt(REFLECTIVE_KEY_EXTENSION_TAG, reflectivePayload(scope as number | bigint, field as number | bigint));
    return;
  }
  if (Array.isArray(record['entries'])) {
    const entries = record['entries'] as { key: unknown; value: unknown }[];
    writer.writeMapHeader(entries.length);
    for (const entry of entries) {
      const id = typeof entry.key === 'bigint' ? entry.key : BigInt(entry.key as number);
      if (id <= 0n) throw new TypeError('document map keys must be nonzero field ids');
      writer.writeBin((() => {
        const width = id <= 0xffn ? 1 : id <= 0xffffn ? 2 : id <= 0xffff_ffffn ? 4 : 8;
        const bytes = new Uint8Array(width);
        let rest = id;
        for (let i = 0; i < width; i += 1) { bytes[i] = Number(rest & 0xffn); rest >>= 8n; }
        return bytes;
      })());
      writeRowDVal(writer, entry.value, depth + 1);
    }
    return;
  }
  throw new TypeError(`${'row DVal'}: literal document carries an unsupported value`);
}

/** Canonical base58 RecordId string (the numeric row `id` member). */
function readRowRecordId(reader: StrictReader): string {
  const raw = reader.readStr();
  if (!/^[1-9A-HJ-NP-Za-km-z]+$/.test(raw)) {
    throw decodeError('numeric row member 1 (id) is not a canonical base58 RecordId');
  }
  return raw;
}

/** One numeric row envelope: `{tag: {0: value, 1?: id}}` (a second envelope
 * entry stays `decode`; an unknown member id is skipped within the physical
 * skip budget, while a duplicated id and a missing value stay `decode`).
 * Each row value is a `DVal` root: the slice budget of the enclosing decode
 * is not its depth. */
function readNumericRow(reader: StrictReader, tag: number, envelopeCount: number): Record<string, unknown> {
  const payloadCount = reader.readMapHeader();
  let value: unknown;
  let id: string | undefined;
  let seenValue = false;
  let seenId = false;
  const unknownSeen = new Set<number>();
  for (let i = 0; i < payloadCount; i += 1) {
    const member = reader.readIdentifier('numeric row member id');
    if (typeof member !== 'number' || !Number.isSafeInteger(member)) {
      throw decodeError('numeric row member keys must be unsigned');
    }
    if (member === 0 && !seenValue) {
      seenValue = true;
      if (tag === NUMERIC_ROW_FULL) {
        const marker = reader.peekByte();
        if (marker === undefined || marker < 0xc4 || marker > 0xc6) {
          throw decodeError('tag 22 BIN must encode a DVal map');
        }
        const bytes = reader.readBin();
        const inner = new StrictReader(bytes);
        const decoded = readRowDVal(inner, 'tag 22 row value', 0);
        inner.finish();
        if (!isRowMapValue(decoded)) throw decodeError('tag 22 BIN must encode a DVal map');
        value = decoded;
      } else if (tag === NUMERIC_ROW_PROJECTION) {
        // `ProjectionValues` deserializes a MAP: a scalar payload is the
        // serde invalid-type `decode` class, never invalid-shape.
        let slotCount: number;
        try {
          slotCount = reader.readMapHeader();
        } catch (error) {
          if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
            throw decodeError('projection row value must be a keyed slot map, not a scalar');
          }
          throw error;
        }
        const entries: { key: number | bigint; value: unknown }[] = [];
        const seen = new Set<string>();
        for (let e = 0; e < slotCount; e += 1) {
          const slotMarker = reader.peekByte();
          if (slotMarker === undefined || (slotMarker >= 0xa0 && slotMarker <= 0xbf)
            || slotMarker === 0xd9 || slotMarker === 0xda || slotMarker === 0xdb) {
            throw decodeError('projection slot keys must be unsigned');
          }
          const slot = reader.readIdentifier('projection slot');
          const key = String(slot);
          if (seen.has(key)) throw decodeError('duplicate projection output slot');
          seen.add(key);
          entries.push({ key: slot, value: readRowDVal(reader, 'projection row value', 0) });
        }
        value = { entries };
      } else {
        value = readRowDVal(reader, 'tag 24 row value', 0);
        if (isRowMapValue(value)) throw decodeError('tag 24 row must contain a non-map DVal');
      }
    } else if (member === 1 && !seenId) {
      seenId = true;
      id = readRowRecordId(reader);
    } else if (member === 0 || member === 1) {
      throw decodeError('duplicate numeric row member');
    } else if (unknownSeen.has(member)) {
      throw decodeError(`duplicate unknown numeric row member id ${member}`);
    } else {
      // Lane #2618(b): a success reply may gain optional members within one
      // query-version major — an unknown member id is SKIPPED within the
      // physical skip budget (the row's slice budget is intentionally its
      // own, like the DVal root below); a duplicated id, known or unknown,
      // stays the `decode` refusal.
      unknownSeen.add(member);
      reader.skipUnknownValue('numeric row unknown member');
    }
  }
  if (!seenValue) throw decodeError('missing numeric row value');
  if (envelopeCount > 1) {
    // `numeric_record` (query_record.rs 246): a second ENVELOPE entry is the
    // `decode` class — checked against the enclosing map count, so a numeric
    // row followed by sibling envelope members (e.g. the populated cursor
    // page's `has_more`) decodes cleanly.
    throw decodeError('numeric row envelope has extra entries');
  }
  const rowKind = tag === NUMERIC_ROW_FULL ? 'full' : tag === NUMERIC_ROW_PROJECTION ? 'projection' : 'result';
  const wire = tag === NUMERIC_ROW_FULL ? 'value' : tag === NUMERIC_ROW_PROJECTION ? 'values' : 'value';
  return {
    rowKind,
    [wire]: value,
    ...(id !== undefined ? { id } : {}),
  } as Record<string, unknown>;
}

function writeNumericRow(writer: WireWriter, value: Record<string, unknown>): void {
  const rowKind = value['rowKind'];
  if (rowKind !== 'full' && rowKind !== 'projection' && rowKind !== 'result') {
    throw new TypeError('numeric row requires rowKind "full" | "projection" | "result"');
  }
  const tag = rowKind === 'full' ? NUMERIC_ROW_FULL : rowKind === 'projection' ? NUMERIC_ROW_PROJECTION : NUMERIC_ROW_RESULT;
  const wire = rowKind === 'projection' ? 'values' : 'value';
  const raw = value[wire];
  if (raw === undefined) throw new TypeError(`numeric ${rowKind} row requires "${wire}"`);
  const id = value['id'];
  if (id !== undefined && id !== null && typeof id !== 'string') {
    throw new TypeError('numeric row id must be a base58 RecordId string');
  }
  writer.writeMapHeader(1);
  writer.writeUnsigned(tag);
  const members = id !== undefined && id !== null ? 2 : 1;
  writer.writeMapHeader(members);
  writer.writeUnsigned(0);
  if (rowKind === 'full') {
    if (!isRowMapValue(raw)) throw new TypeError('numeric full row requires a DVal map value');
    const inner = new WireWriter();
    writeRowDVal(inner, raw, 0);
    writer.writeBin(inner.finish());
  } else if (rowKind === 'projection') {
    if (!isRowMapValue(raw)) throw new TypeError('numeric projection row requires a slot-keyed map value');
    const entries = raw.entries as { key: unknown; value: unknown }[];
    writer.writeMapHeader(entries.length);
    for (const entry of entries) {
      writer.writeUnsigned(entry.key as number | bigint);
      writeRowDVal(writer, entry.value, 0);
    }
  } else {
    if (isRowMapValue(raw)) throw new TypeError('numeric result row requires a non-map DVal value');
    writeRowDVal(writer, raw, 0);
  }
  if (id !== undefined && id !== null) {
    writer.writeUnsigned(1);
    writer.writeStr(id as string);
  }
}

/** The typed reply slot: `{reply_type_id: payload}`. */
function readTypedReply(reader: StrictReader, id: number | bigint, envelopeCount: number): Record<string, unknown> {
  // The numeric row tags 22/23/24 ride the SAME unsigned-key envelope
  // (`query_record.rs` visit_map: `22..=24 => numeric_record`) — their
  // refusals are the `decode` class, never an unknown identifier.
  if (typeof id === 'number' && id >= NUMERIC_ROW_FULL && id <= NUMERIC_ROW_RESULT) {
    return readNumericRow(reader, id, envelopeCount);
  }
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || !isTypedReplyId(id)) {
    throw invalidIdentifier('no typed reply owns this reply_type_id');
  }
  // Payload nesting is fixed by the tables, except the access tree, which follows the resources.
  // Lane #2618(b): the envelope map `{reply_type_id: payload}` already
  // consumed one physical container in `read()` — every family reader
  // receives the budget of its own payload map (readFieldMap convention).
  const depth = MAX_SKIP_DEPTH - 1;
  switch (id) {
    case 0: case 1: case 2:
      return readExportReply(reader, id, depth);
    case 4:
      return readChangesSinceReply(reader, depth);
    case 8:
      return readSeedStatusReply(reader, depth);
    case 11:
      return readListSubscriptionsReply(reader, depth);
    case 12:
      return readListPublicationsReply(reader, depth);
    case 13:
      return { typedReply: id, ...readListIndexesReceipt(reader, depth) };
    case 15:
      return readRepoReceiptReply(reader, depth);
    case 16:
      return readAccessTreeReply(reader, depth);
    case 17:
      return readFunctionValidatorReply(reader, depth);
    case 18:
      return { typedReply: id, ...readSchemaReceipt(reader, depth) };
    case 20:
      return readBufferConfigReply(reader, depth);
    case 21:
      return readDictionaryReceipt(reader, depth);
    case 25:
      return { typedReply: id, ...readFieldMap(reader, DESCRIBE_TABLE_FIELDS, 'describe table receipt', depth) };
    case 26:
      return readListDirectoryReply(reader, depth);
    case 27:
      return readBackupReceiptReply(reader, depth);
    default: {
      const fields = MIGRATION_REPLY_FIELDS[id];
      if (fields === undefined) {
        throw decodeError(`typed reply id ${id} has no TypeScript payload reader (migration consumer lane)`);
      }
      const payload = readFieldMap(reader, fields, `typed reply ${id}`, depth);
      return { typedReply: id, ...payload };
    }
  }
}

export function readTypedReplyPayload(reader: StrictReader, id: number | bigint): Record<string, unknown> {
  return readTypedReply(reader, id, 1);
}

function writeTypedReply(writer: WireWriter, value: Record<string, unknown>): void {
  // Mirror of `readTypedReply`: the writer emits the envelope map header
  // itself, so one physical container is charged before the payload map.
  const depth = MAX_SKIP_DEPTH - 1;
  const id = value['typedReply'];
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || !isTypedReplyId(id)) {
    throw new TypeError(`QueryRecord typed reply value carries no implemented reply id`);
  }
  const payload: Record<string, unknown> = { ...value };
  delete payload['typedReply'];
  writer.writeMapHeader(1);
  writer.writeUnsigned(id);
  switch (id) {
    case 0: case 1: case 2:
      writeExportReply(writer, id, payload, depth);
      return;
    case 4:
      writeChangesSinceReply(writer, payload, depth);
      return;
    case 8:
      writeSeedStatusReply(writer, payload, depth);
      return;
    case 11:
      writeListSubscriptionsReply(writer, payload, depth);
      return;
    case 12:
      writeListPublicationsReply(writer, payload, depth);
      return;
    case 13:
      writeListIndexesReceipt(writer, payload, depth);
      return;
    case 15:
      writeRepoReceiptReply(writer, payload, depth);
      return;
    case 16:
      writeAccessTreeReply(writer, payload, depth);
      return;
    case 17:
      writeFunctionValidatorReply(writer, payload, depth);
      return;
    case 18:
      writeSchemaReceipt(writer, payload, depth);
      return;
    case 20:
      writeBufferConfigReply(writer, payload, depth);
      return;
    case 21:
      writeDictionaryReceipt(writer, payload, depth);
      return;
    case 25:
      writeFieldMap(writer, DESCRIBE_TABLE_FIELDS, payload, depth);
      return;
    case 26:
      writeListDirectoryReply(writer, payload, depth);
      return;
    case 27:
      writeBackupReceiptReply(writer, payload, depth);
      return;
    default: {
      const fields = MIGRATION_REPLY_FIELDS[id];
      if (fields === undefined) {
        throw new TypeError(`QueryRecord typed reply value carries no implemented reply id`);
      }
      writeFieldMap(writer, fields, payload, depth);
    }
  }
}

export const QUERY_RECORD_ADAPTER: WireDictAdapter = {
  typeName: 'QueryRecord',

  read(reader: StrictReader, budget: number): WireValue | Uint8Array | Record<string, unknown> {
    const marker = reader.peekByte();
    if (marker === undefined) {
      throw new WireStrictError('decode', 'QueryRecord: MessagePack input ended early');
    }
    // Wire mode refuses the bin frame (`binary bytes are not numeric row
    // records`, query_record.rs visit_bytes) — the named IdBytes form has no
    // numeric encoding any more.
    if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) {
      throw new WireStrictError('decode', 'QueryRecord: binary bytes are not numeric row records');
    }
    if (budget <= 0) {
      throw new WireStrictError('decode', 'QueryRecord: nested slice depth budget exceeded');
    }
    // The wire-mode record slot (`QueryRecordMapKey`): a map whose FIRST key
    // is an UNSIGNED identifier is the typed reply / numeric row envelope;
    // every other first key (string, signed, container, nil/bool/float) is a
    // typed refusal per `QueryRecordMapKeyVisitor` + the wire-mode visit_map.
    if ((marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf) {
      const count = reader.readMapHeader();
      const keyMarker = reader.peekByte();
      if (count === 0) {
        // Wire mode: the numeric row envelope requires an unsigned tag; the
        // empty map has none (`numeric row envelope requires an unsigned tag`).
        throw new WireStrictError('decode', 'QueryRecord: numeric row envelope requires an unsigned tag');
      }
      if (keyMarker === undefined) {
        throw new WireStrictError('decode', 'QueryRecord: MessagePack input ended early');
      }
      if (isUnsignedMarker(keyMarker)) {
        const id = readUnsignedId(reader, 'QueryRecord reply_type_id');
        const value = readTypedReply(reader, id, count);
        if (count > 1) {
          // Rust `TypedReplyDtoVisitor`: a second envelope entry is
          // EXTERNAL_ENUM_MULTIPLE_ENTRIES (parsed before raising).
          for (let i = 1; i < count; i += 1) {
            reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord typed reply envelope');
            reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord typed reply envelope');
          }
          throw new WireStrictError('multiple-entries', 'QueryRecord: typed reply envelope must contain exactly one entry');
        }
        return value;
      }
      if (isSignedMarker(keyMarker)) {
        // `QueryRecordMapKeyVisitor::visit_i*` — EXTERNAL_ENUM_INVALID_IDENTIFIER.
        throw invalidIdentifier('a signed integer is not a record map key');
      }
      const keyIsText = (keyMarker >= 0xa0 && keyMarker <= 0xbf) || keyMarker === 0xd9
        || keyMarker === 0xda || keyMarker === 0xdb;
      const keyIsBin = keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6;
      if (keyIsText || keyIsBin) {
        // Wire mode knows no string-keyed Direct record map: the FIRST key
        // must be an unsigned reply/row tag (`numeric row envelope requires
        // an unsigned tag`).
        throw new WireStrictError('decode', 'QueryRecord: numeric row envelope requires an unsigned tag');
      }
      if (isArrayMarker(keyMarker) || keyMarker === 0xc7 || keyMarker === 0xc8 || keyMarker === 0xc9) {
        throw new WireStrictError('decode', 'QueryRecord: container map key is not a record');
      }
      // nil / bool / float at the map-key site (visit_unit / visit_bool /
      // visit_f* of `QueryRecordMapKeyVisitor`).
      throw new WireStrictError('invalid-shape', 'QueryRecord: map key is not a string data key or unsigned reply identifier');
    }
    // Wire mode refuses every other deserialize_any shape: bare scalars,
    // arrays and ext frames carry no numeric row encoding any more
    // (`scalar is not a numeric row record` / `sequence is not a numeric row
    // record`); the numeric wire knows only the unsigned-tag envelopes above.
    if (isArrayMarker(marker)) {
      throw new WireStrictError('decode', 'QueryRecord: sequence is not a numeric row record');
    }
    throw new WireStrictError('decode', 'QueryRecord: scalar is not a numeric row record');
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (value instanceof Uint8Array) {
      // `IdBytes`: serialize_bytes (query_record.rs 63-65); the canonical
      // bin form of `writer.writeValue`.
      writer.writeValue(value);
      return;
    }
    if (budget <= 0) {
      throw new WireStrictError('decode', 'QueryRecord: nested slice depth budget exceeded');
    }
    if (typeof value === 'object' && value !== null && 'typedReply' in (value as Record<string, unknown>)) {
      writeTypedReply(writer, value as Record<string, unknown>);
      return;
    }
    if (typeof value === 'object' && value !== null && 'rowKind' in (value as Record<string, unknown>)) {
      writeNumericRow(writer, value as Record<string, unknown>);
      return;
    }
    writeQueryValueTree(writer, value, budget);
  },
};
