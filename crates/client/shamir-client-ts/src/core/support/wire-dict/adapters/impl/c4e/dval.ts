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
import { MAX_SKIP_DEPTH, SLICE_DEPTH_BUDGET, StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { normalizeInt } from '../../../root/common.js';
import { OperandExt } from '../c4j/query-value.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

/** Local decode refusal; never returns so marker narrowing holds. */
function decodeError(message: string): never {
  throw new WireStrictError('decode', `DVal: ${message}`);
}

/** True for a fixmap/map16/32 marker byte (local narrow re-check). */
function isMapMarkerByte(marker: number | undefined): boolean {
  return marker !== undefined && ((marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf);
}

/** Rust `DVAL_MAX_DECODE_DEPTH` (operand.rs): a root value is depth zero. */
const DVAL_MAX_DECODE_DEPTH = 64;

const I64_MAX = 0x7fff_ffff_ffff_ffffn;

/** Encode a JS number/bigint as a DVal Float or Int/Uint scalar. */
export function writeDValNumber(writer: WireWriter, value: number | bigint): void {
  if (typeof value === 'number') {
    if (Number.isInteger(value)) writer.writeSigned(BigInt(value));
    else writer.writeF64(value);
    return;
  }
  if (value > I64_MAX) writer.writeUnsigned(value);
  else writer.writeSigned(value);
}

/** Decode one literal `DVal` value (executable/reflective EXT is refused). */
export function readDVal(reader: StrictReader, what: string, depth = 0): unknown {
  return readDValImpl(reader, what, depth, false);
}

/** Decode one write-slot `DVal` (executable EXT allowed, reflective refused). */
export function readWriteDVal(reader: StrictReader, what: string, depth = 0): unknown {
  return readDValImpl(reader, what, depth, true);
}

function readDValImpl(reader: StrictReader, what: string, depth: number, writeSlot: boolean): unknown {
  if (depth > DVAL_MAX_DECODE_DEPTH) decodeError(`${what}: nesting exceeds maximum decode depth`);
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
  if (marker === 0xca) return { f64: reader.readF32() };
  if (marker === 0xcb) return { f64: reader.readF64() };
  if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) {
    return reader.readBin();
  }
  if (marker >= 0xa0 && marker <= 0xbf || marker === 0xd9 || marker === 0xda || marker === 0xdb) {
    return reader.readStr();
  }
  if (marker >= 0x90 && marker <= 0x9f || marker === 0xdc || marker === 0xdd) {
    const count = reader.readArrayHeader();
    const items: unknown[] = [];
    for (let i = 0; i < count; i += 1) items.push(readDValImpl(reader, what, depth + 1, writeSlot));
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
      entries.push({ key: fieldKeyToId(keyBytes, what), value: readDValImpl(reader, what, depth + 1, writeSlot) });
    }
    return { entries };
  }
  // EXT markers: executable (tag 1) / reflective (tag 2). Literal slots
  // refuse both; write-value slots allow the executable node only.
  if (!writeSlot) {
    reader.skipValue(MAX_SKIP_DEPTH, what);
    decodeError(`${what}: literal document refuses executable and reflective nodes`);
  }
  let ext: { extType: number; data: Uint8Array };
  try {
    ext = reader.readExt(new Set([1, 2]));
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      decodeError(`${what}: unexpected DVal extension tag`);
    }
    throw error;
  }
  if (ext.extType === 2) {
    decodeError(`${what}: reflective keys are not valid in write-value slots`);
  }
  return { extType: 1, data: ext.data };
}

/** The canonical `K(F)` storage key: the smallest 1/2/4/8-byte LE bin. */
export function fieldKeyToId(bytes: Uint8Array, what: string): bigint {
  let id = 0n;
  for (let i = bytes.length - 1; i >= 0; i -= 1) id = (id << 8n) | BigInt(bytes[i]!);
  if (id === 0n) decodeError(`${what}: field key bin must encode a nonzero field id`);
  const expected = bytes.length === 1 || bytes.length === 2 || bytes.length === 4 || bytes.length === 8;
  if (!expected) decodeError(`${what}: field key bin must be 1, 2, 4 or 8 bytes`);
  // Rust parity (ops/write/operand.rs decode_field_key): the bin must be
  // the smallest width — `field_key(field) != key` is the "not canonically
  // encoded" refusal (the `decode` class).
  if (fieldIdToKey(id).length !== bytes.length) {
    decodeError(`${what}: field key bin is not canonically encoded`);
  }
  return id;
}

/** Write one literal `DVal` value (canonical scalar forms, `K(F)` map keys). */
export function writeDVal(writer: WireWriter, value: unknown, what: string): void {
  writeDValImpl(writer, value, what, false);
}

/** Write one write-slot `DVal` (executable EXT allowed, reflective refused). */
export function writeWriteDVal(writer: WireWriter, value: unknown, what: string): void {
  writeDValImpl(writer, value, what, true);
}

function writeDValImpl(writer: WireWriter, value: unknown, what: string, writeSlot: boolean): void {
  if (writeSlot && value instanceof OperandExt) {
    writer.writeExt(1, value.data);
    return;
  }
  if (value === null || value === undefined) {
    writer.writeNil();
    return;
  }
  if (typeof value === 'boolean') {
    writer.writeBool(value);
    return;
  }
  if (typeof value === 'number' || typeof value === 'bigint') {
    writeDValNumber(writer, value);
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
    for (const item of value) writeDValImpl(writer, item, what, writeSlot);
    return;
  }
  const record = value as Record<string, unknown>;
  if (writeSlot && typeof record['extType'] === 'number' && record['data'] instanceof Uint8Array) {
    if (record['extType'] !== 1) {
      throw new TypeError(`${what}: reflective keys are not valid in write-value slots`);
    }
    writer.writeExt(1, record['data'] as Uint8Array);
    return;
  }
  if (Array.isArray(record['entries'])) {
    const entries = record['entries'] as { key: unknown; value: unknown }[];
    writer.writeMapHeader(entries.length);
    for (const entry of entries) {
      const id = typeof entry.key === 'bigint' ? entry.key : BigInt(entry.key as number);
      if (id <= 0n) throw new TypeError(`${what}: document map keys must be nonzero field ids`);
      writer.writeBin(fieldIdToKey(id));
      writeDValImpl(writer, entry.value, what, writeSlot);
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

// ── the general `DVal` codec (the `DVal` adapter) ───────────────────────────
//
// Rust `ops/write/operand.rs` `Deserialize for DVal` (decode_dval) accepts
// both extension tags: tag 1 (executable `FilterValue` payload that must be
// a valid top-level write operand) and tag 2 (canonical `(u64, FieldId)`
// tuple). Map keys are canonical `K(F)` BINs with no duplicate field ids;
// nesting is bounded at DVAL_MAX_DECODE_DEPTH.

const OPERAND_EXTENSION_TAG = 1;
const REFLECTIVE_KEY_EXTENSION_TAG = 2;
const DVAL_TOP_LEVEL_OPERANDS: ReadonlySet<string> = new Set(['QueryRef', 'FnCall', 'Expr', 'Cond', 'Param', 'Reactive']);

function isRecordValue(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

/** Rust `valid_write_operand` (ops/write/operand.rs 330-370). */
function validWriteOperand(value: unknown, allowRef: boolean, depth: number): boolean {
  if (depth > DVAL_MAX_DECODE_DEPTH) return false;
  if (!isRecordValue(value) || typeof value['variant'] !== 'string') return false;
  switch (value['variant']) {
    case 'FieldRef':
      return allowRef;
    case 'FnCall': {
      const call = value['call'];
      if (typeof call === 'string') return true;
      return isRecordValue(call) && Array.isArray(call['args'])
        && (call['args'] as unknown[]).every((arg) => validWriteOperand(arg, true, depth + 1));
    }
    case 'Array':
      return Array.isArray(value['value'])
        && (value['value'] as unknown[]).every((item) => validWriteOperand(item, false, depth + 1));
    case 'Expr': {
      const expr = value['expr'];
      return isRecordValue(expr) && Array.isArray(expr['args'])
        && (expr['args'] as unknown[]).every((arg) => validWriteOperand(arg, false, depth + 1));
    }
    case 'Cond': {
      const cond = value['cond'];
      return isRecordValue(cond)
        && validWriteOperand(cond['then'], false, depth + 1)
        && validWriteOperand(cond['else'], false, depth + 1);
    }
    case 'Null': case 'Bool': case 'Int': case 'Float': case 'Binary': case 'String':
    case 'QueryRef': case 'Param': case 'Reactive': case 'LiteralKey': case 'Navigation': case 'LiteralDocument':
      return true;
    default:
      return false;
  }
}

function validTopLevelOperand(value: unknown): boolean {
  return isRecordValue(value) && typeof value['variant'] === 'string'
    && DVAL_TOP_LEVEL_OPERANDS.has(value['variant'])
    && validWriteOperand(value, false, 0);
}

/** Decode one executable EXT payload through the published `FilterValue` codec. */
function decodeExecutablePayload(data: Uint8Array, what: string): void {
  const inner = new StrictReader(data);
  let operand: unknown;
  try {
    operand = sliceCodec().read(inner, 'FilterValue', SLICE_DEPTH_BUDGET);
    inner.finish();
  } catch (error) {
    if (error instanceof WireStrictError) {
      decodeError(`${what}: operand payload is invalid (${error.message})`);
    }
    throw error;
  }
  if (!validTopLevelOperand(operand)) {
    decodeError(`${what}: operand node is not valid in this write-slot context`);
  }
}

/** Rust `ReflectiveKey` decode: a canonical `(u64, FieldId)` tuple. */
function decodeReflectivePayload(data: Uint8Array, what: string): void {
  const inner = new StrictReader(data);
  const count = inner.readArrayHeader();
  if (count !== 2) decodeError(`${what}: reflective key payload must be a [scope, field] pair`);
  const scope = inner.readU64();
  const field = inner.readU64();
  inner.finish();
  if (field === 0n) decodeError(`${what}: reflective key field id must be nonzero`);
  const canonical = new WireWriter();
  canonical.writeArrayHeader(2);
  canonical.writeUnsigned(scope);
  canonical.writeUnsigned(field);
  const bytes = canonical.finish();
  if (bytes.length !== data.length || bytes.some((byte, i) => byte !== data[i])) {
    decodeError(`${what}: reflective key payload is not canonically encoded`);
  }
}

/** Decode one general `DVal` value (Rust `DVal::deserialize`). */
export function readGeneralDVal(reader: StrictReader, what: string, depth = 0): unknown {
  if (depth > DVAL_MAX_DECODE_DEPTH) decodeError(`${what}: nesting exceeds maximum decode depth`);
  const marker = reader.peekByte();
  if (marker === undefined) decodeError(`${what}: MessagePack input ended early`);
  if (marker === 0xc0) {
    reader.readNil();
    return null;
  }
  if (marker === 0xc2 || marker === 0xc3) return reader.readBool();
  if (marker <= 0x7f || marker >= 0xe0 || marker === 0xcc || marker === 0xcd || marker === 0xce || marker === 0xcf || marker === 0xd0 || marker === 0xd1 || marker === 0xd2 || marker === 0xd3) {
    return normalizeInt(reader.readI64());
  }
  if (marker === 0xca) return { f64: reader.readF32() };
  if (marker === 0xcb) return { f64: reader.readF64() };
  if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) return reader.readBin();
  if (marker >= 0xa0 && marker <= 0xbf || marker === 0xd9 || marker === 0xda || marker === 0xdb) return reader.readStr();
  if (marker >= 0x90 && marker <= 0x9f || marker === 0xdc || marker === 0xdd) {
    const count = reader.readArrayHeader();
    const items: unknown[] = [];
    for (let i = 0; i < count; i += 1) items.push(readGeneralDVal(reader, what, depth + 1));
    return items;
  }
  if (isMapMarkerByte(marker)) {
    const count = reader.readMapHeader();
    const entries: { key: bigint; value: unknown }[] = [];
    const seen = new Set<bigint>();
    for (let i = 0; i < count; i += 1) {
      const keyMarker = reader.peekByte();
      if (keyMarker === undefined || !(keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6)) {
        decodeError(`${what}: document field key is not a BIN value`);
      }
      const id = fieldKeyToId(reader.readBin(), what);
      if (seen.has(id)) decodeError(`${what}: duplicate document field id`);
      seen.add(id);
      entries.push({ key: id, value: readGeneralDVal(reader, what, depth + 1) });
    }
    return { entries };
  }
  if ((marker >= 0xd4 && marker <= 0xd8) || marker === 0xc7 || marker === 0xc8 || marker === 0xc9) {
    let ext: { extType: number; data: Uint8Array };
    try {
      ext = reader.readExt(new Set([OPERAND_EXTENSION_TAG, REFLECTIVE_KEY_EXTENSION_TAG]));
    } catch (error) {
      if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
        decodeError(`${what}: unexpected DVal extension tag`);
      }
      throw error;
    }
    if (ext.extType === OPERAND_EXTENSION_TAG) {
      decodeExecutablePayload(ext.data, what);
      return { extType: 1, data: ext.data };
    }
    decodeReflectivePayload(ext.data, what);
    return { extType: 2, data: ext.data };
  }
  decodeError(`${what}: unsupported MessagePack marker in a DVal value`);
}

/** Encode one general `DVal` value (Rust `DValRef::serialize`). */
export function writeGeneralDVal(writer: WireWriter, value: unknown, what: string): void {
  if (value === null || value === undefined) {
    writer.writeNil();
    return;
  }
  if (typeof value === 'boolean') {
    writer.writeBool(value);
    return;
  }
  if (typeof value === 'number' || typeof value === 'bigint') {
    writeDValNumber(writer, value);
    return;
  }
  if (isRecordValue(value) && 'f64' in value) {
    writer.writeF64(value['f64'] as number);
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
    for (const item of value) writeGeneralDVal(writer, item, what);
    return;
  }
  if (isRecordValue(value) && typeof value['extType'] === 'number' && value['data'] instanceof Uint8Array) {
    const tag = value['extType'];
    const data = value['data'] as Uint8Array;
    if (tag === OPERAND_EXTENSION_TAG) {
      decodeExecutablePayload(data, what);
    } else if (tag === REFLECTIVE_KEY_EXTENSION_TAG) {
      decodeReflectivePayload(data, what);
    } else {
      throw new TypeError(`${what}: unexpected DVal extension tag ${tag}`);
    }
    writer.writeExt(tag, data);
    return;
  }
  if (isRecordValue(value) && Array.isArray(value['entries'])) {
    const entries = value['entries'] as { key: unknown; value: unknown }[];
    const seen = new Set<bigint>();
    writer.writeMapHeader(entries.length);
    for (const entry of entries) {
      const id = typeof entry.key === 'bigint'
        ? entry.key
        : typeof entry.key === 'number' && Number.isSafeInteger(entry.key) ? BigInt(entry.key) : 0n;
      if (id <= 0n) throw new TypeError(`${what}: document map keys must be nonzero field ids`);
      if (seen.has(id)) decodeError(`${what}: duplicate document field id`);
      seen.add(id);
      writer.writeBin(fieldIdToKey(id));
      writeGeneralDVal(writer, entry.value, what);
    }
    return;
  }
  throw new TypeError(`${what}: DVal carries an unsupported value`);
}

export const DVAL_ADAPTER: WireDictAdapter = {
  typeName: 'DVal',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) decodeError('nested slice depth budget exceeded');
    return readGeneralDVal(reader, 'DVal');
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) decodeError('nested slice depth budget exceeded');
    writeGeneralDVal(writer, value, 'DVal');
  },
};
