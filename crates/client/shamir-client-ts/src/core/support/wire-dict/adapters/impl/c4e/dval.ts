/**
 * The literal `DVal` value tree of `FilterValue::LiteralDocument`
 * (`crates/query/shamir-query-types/src/ops/write/operand.rs` DValRef):
 * plain scalars, arrays and maps keyed by the canonical `K(F)` field-key
 * BIN (smallest 1/2/4/8-byte little-endian form); executable and
 * reflective EXT nodes are refused on decode and unrepresentable on write.
 *
 * Named-form TS value: null / boolean / number / bigint / string /
 * Uint8Array / arrays / boxed `{ f64 }`, with object maps as
 * `{ entries: [{ key: F, value: DVal }...] }` in insertion order.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { normalizeInt } from '../../../root/common.js';

/** True for a fixmap/map16/32 marker byte (local narrow re-check). */
function isMapMarkerByte(marker: number | undefined): boolean {
  return marker !== undefined && ((marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf);
}

/** Decode one literal `DVal` value (executable/reflective EXT is refused). */
export function readDVal(reader: StrictReader, what: string): unknown {
  const marker = reader.peekByte();
  if (marker === undefined) decodeError(`${what}: MessagePack input ended early`);
  if (marker === 0xc0) {
    reader.readNil();
    return null;
  }
  if (marker === 0xc2 || marker === 0xc3) return reader.readBool();
  if (marker <= 0x7f || marker >= 0xe0 || marker === 0xcc || marker === 0xcd || marker === 0xce || marker === 0xcf || marker === 0xd0 || marker === 0xd1 || marker === 0xd2 || marker === 0xd3) {
    // Signed and unsigned integer markers both land on the i64 read; an
    // unsigned above i64::MAX stays the `Uint` named form (bigint).
    const signed = reader.readI64();
    return normalizeInt(signed);
  }
  if (marker === 0xca || marker === 0xcb) return { f64: reader.readF64() };
  if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) {
    return reader.readBin();
  }
  if (marker >= 0xa0 && marker <= 0xbf || marker === 0xd9 || marker === 0xda || marker === 0xdb) {
    return reader.readStr();
  }
  if (marker >= 0x90 && marker <= 0x9f || marker === 0xdc || marker === 0xdd) {
    const count = reader.readArrayHeader();
    const items: unknown[] = [];
    for (let i = 0; i < count; i += 1) items.push(readDVal(reader, what));
    return items;
  }
  if (isMapMarkerByte(marker)) {
    const count = reader.readMapHeader();
    const entries: { key: bigint; value: unknown }[] = [];
    for (let i = 0; i < count; i += 1) {
      const keyMarker = reader.peekByte();
      if (keyMarker === undefined || !(keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6)) {
        decodeError(`${what}: document map key must be a K(F) field-key bin`);
      }
      const keyBytes = reader.readBin();
      entries.push({ key: fieldKeyToId(keyBytes, what), value: readDVal(reader, what) });
    }
    return { entries };
  }
  // EXT markers (executable / reflective key) are not literal documents.
  reader.skipValue(MAX_SKIP_DEPTH, what);
  decodeError(`${what}: literal document refuses executable and reflective nodes`);
}

/** The canonical `K(F)` storage key: the smallest 1/2/4/8-byte LE bin. */
export function fieldKeyToId(bytes: Uint8Array, what: string): bigint {
  let id = 0n;
  for (let i = bytes.length - 1; i >= 0; i -= 1) id = (id << 8n) | BigInt(bytes[i]!);
  if (id === 0n) decodeError(`${what}: field key bin must encode a nonzero field id`);
  const expected = bytes.length === 1 || bytes.length === 2 || bytes.length === 4 || bytes.length === 8;
  if (!expected) decodeError(`${what}: field key bin must be 1, 2, 4 or 8 bytes`);
  return id;
}

/** Write one literal `DVal` value (canonical scalar forms, `K(F)` map keys). */
export function writeDVal(writer: WireWriter, value: unknown, what: string): void {
  if (value === null || value === undefined) {
    writer.writeNil();
    return;
  }
  if (typeof value === 'boolean') {
    writer.writeBool(value);
    return;
  }
  if (typeof value === 'number' || typeof value === 'bigint') {
    const raw = typeof value === 'number' ? BigInt(value) : value;
    writer.writeSigned(raw);
    return;
  }
  if (typeof value === 'object' && value !== null && 'f64' in (value as Record<string, unknown>)) {
    writer.writeF64((value as { f64: number }).f64);
    return;
  }
  if (value instanceof Uint8Array) {
    writer.writeBin(value);
    return;
  }
  if (typeof value === 'string') {
    writer.writeStr(value);
    return;
  }
  if (Array.isArray(value)) {
    writer.writeArrayHeader(value.length);
    for (const item of value) writeDVal(writer, item, what);
    return;
  }
  const record = value as Record<string, unknown>;
  if (Array.isArray(record['entries'])) {
    const entries = record['entries'] as { key: unknown; value: unknown }[];
    writer.writeMapHeader(entries.length);
    for (const entry of entries) {
      const id = typeof entry.key === 'bigint' ? entry.key : BigInt(entry.key as number);
      if (id <= 0n) throw new TypeError(`${what}: document map keys must be nonzero field ids`);
      writer.writeBin(fieldIdToKey(id));
      writeDVal(writer, entry.value, what);
    }
    return;
  }
  throw new TypeError(`${what}: literal document carries an unsupported value`);
}

/** Inverse of `fieldKeyToId`: the smallest 1/2/4/8-byte LE bin for `id`. */
export function fieldIdToKey(id: bigint): Uint8Array {
  const width = id <= 0xffn ? 1 : id <= 0xffffn ? 2 : id <= 0xffff_ffffn ? 4 : 8;
  const bytes = new Uint8Array(width);
  let rest = id;
  for (let i = 0; i < width; i += 1) {
    bytes[i] = Number(rest & 0xffn);
    rest >>= 8n;
  }
  return bytes;
}
