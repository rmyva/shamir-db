/**
 * The INSERT record template validator (wire §8–§9): the TS mirror of the
 * authoritative Rust decoders
 * `crates/query/shamir-query-types/src/ops/write/types.rs`
 * (`validate_insert_record` lines 331-338, `insert_record_template_operands`
 * lines 348-378) and
 * `crates/query/shamir-query-types/src/wire/preflight/raw_cursor/storage.rs`
 * (`walk_storage_value` lines 23-61, `walk_template_storage_value`
 * lines 213-243, `read_storage_key` lines 88-120, `walk_ext_operand`
 * lines 135-162).
 *
 * A record BIN that passes the literal storage walk (every map key at every
 * level a canonical shortest-width nonzero little-endian BIN field id, no
 * duplicate field ids per map, no extension markers, exactly one complete
 * value, bounded depth) stays a literal row. Any other record is admitted
 * only as an executable-write template: the strict template walk additionally
 * admits, at any VALUE position, exactly the EXT +1 write operand whose
 * payload is exactly one strict numeric executable `FilterValue` whose
 * top-level node is `$query`/`$fn`/`$expr`/`$cond`/binding-param/event (tags
 * 8..=12 and 16, `valid_template_top_level_operand` in types.rs) and whose
 * nested-context rule (`valid_template_operand` in types.rs) admits a `$ref`
 * (FieldRef) only inside a `$fn` argument list. Every refusal is the Rust serde `custom`
 * error mapped by the wire entry mapping — the `decode` class.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { SLICE_DEPTH_BUDGET, StrictReader } from '../../../primitives/reader.js';
import { getAdapter } from '../../index.js';

/** The physical raw-walk depth bound (`raw_cursor/cursor.rs` line 14). */
const MAX_RAW_WIRE_DEPTH = 256;

/** The template AST walk bound (`types.rs` INSERT_TEMPLATE_MAX_WALK_DEPTH). */
const INSERT_TEMPLATE_MAX_WALK_DEPTH = 64;

/** The only EXT type admitted inside an INSERT record BIN (`types.rs` line 321). */
const INSERT_OPERAND_EXTENSION_TAG = 1;

function decodeFail(message: string): never {
  throw new WireStrictError('decode', `insert record: ${message}`);
}

/** Bounds-checked byte cursor (the `RawCursor` port; every read is checked). */
class RawCursor {
  pos = 0;

  constructor(readonly data: Uint8Array) {}

  take(count: number): Uint8Array {
    if (count < 0 || this.pos + count > this.data.length) {
      decodeFail('truncated messagepack frame');
    }
    const slice = this.data.subarray(this.pos, this.pos + count);
    this.pos += count;
    return slice;
  }

  peek(): number {
    if (this.pos >= this.data.length) {
      decodeFail('truncated messagepack frame');
    }
    return this.data[this.pos]!;
  }
}

type Frame =
  | { readonly kind: 'scalar' }
  | { readonly kind: 'array'; readonly count: number }
  | { readonly kind: 'map'; readonly count: number };

function declaredLen32(cursor: RawCursor): number {
  const bytes = cursor.take(4);
  return (((bytes[0]! << 24) | (bytes[1]! << 16) | (bytes[2]! << 8) | bytes[3]!) >>> 0);
}

/** Port of `read_frame` (`raw_cursor/cursor.rs` lines 120-207): scalars are
 * consumed entirely; containers carry their declared child count. */
function readFrame(cursor: RawCursor): Frame {
  const marker = cursor.peek();
  cursor.take(1);
  if ((marker >= 0x00 && marker <= 0x7f) || marker >= 0xe0 || marker === 0xc0 || marker === 0xc2 || marker === 0xc3) {
    return { kind: 'scalar' };
  }
  if (marker === 0xca || marker === 0xcb) {
    cursor.take(marker === 0xca ? 4 : 8);
    return { kind: 'scalar' };
  }
  if (marker >= 0xcc && marker <= 0xd3) {
    cursor.take(1 << (marker & 3));
    return { kind: 'scalar' };
  }
  if (marker >= 0xa0 && marker <= 0xbf) {
    cursor.take(marker & 0x1f);
    return { kind: 'scalar' };
  }
  if ((marker >= 0xd9 && marker <= 0xdb) || (marker >= 0xc4 && marker <= 0xc6)) {
    const width = marker === 0xd9 || marker === 0xc4 ? 1 : marker === 0xda || marker === 0xc5 ? 2 : 4;
    let len: number;
    if (width === 1) {
      len = cursor.take(1)[0]!;
    } else if (width === 2) {
      len = (cursor.take(1)[0]! << 8) | cursor.take(1)[0]!;
    } else {
      len = declaredLen32(cursor);
    }
    cursor.take(len);
    return { kind: 'scalar' };
  }
  if (marker === 0xc7 || marker === 0xc8 || marker === 0xc9 || (marker >= 0xd4 && marker <= 0xd8)) {
    const len =
      marker >= 0xd4
        ? 1 << (marker - 0xd4)
        : marker === 0xc7
          ? cursor.take(1)[0]!
          : marker === 0xc8
            ? (cursor.take(1)[0]! << 8) | cursor.take(1)[0]!
            : declaredLen32(cursor);
    cursor.take(len + 1);
    return { kind: 'scalar' };
  }
  if (marker >= 0x90 && marker <= 0x9f) return { kind: 'array', count: marker & 0x0f };
  if (marker === 0xdc) return { kind: 'array', count: (cursor.take(1)[0]! << 8) | cursor.take(1)[0]! };
  if (marker === 0xdd) return { kind: 'array', count: declaredLen32(cursor) };
  if (marker >= 0x80 && marker <= 0x8f) return { kind: 'map', count: marker & 0x0f };
  if (marker === 0xde) return { kind: 'map', count: (cursor.take(1)[0]! << 8) | cursor.take(1)[0]! };
  if (marker === 0xdf) return { kind: 'map', count: declaredLen32(cursor) };
  decodeFail('malformed messagepack marker');
}

function isMapMarker(marker: number): boolean {
  return (marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf;
}

/** One open container: remaining child slots plus the per-map duplicate set. */
interface StorageFrame {
  remaining: number;
  readonly seen: bigint[] | null;
}

function pushStorageFrame(stack: StorageFrame[], frame: Frame): void {
  let seen: bigint[] | null = null;
  let slots: number;
  if (frame.kind === 'scalar') return;
  if (frame.kind === 'array') {
    slots = frame.count;
  } else {
    seen = [];
    slots = frame.count * 2;
  }
  if (stack.length + 1 > MAX_RAW_WIRE_DEPTH) {
    decodeFail('messagepack nesting exceeds the raw depth bound');
  }
  stack.push({ remaining: slots, seen });
}

/** Port of `read_storage_key` (storage.rs lines 88-120): a canonical
 * shortest-width nonzero little-endian BIN field id. */
function readStorageKey(cursor: RawCursor): bigint {
  const marker = cursor.peek();
  cursor.take(1);
  let len: number;
  if (marker === 0xc4) {
    len = cursor.take(1)[0]!;
  } else if (marker === 0xc5) {
    len = (cursor.take(1)[0]! << 8) | cursor.take(1)[0]!;
  } else if (marker === 0xc6) {
    len = declaredLen32(cursor);
  } else {
    decodeFail('insert record map key is not a BIN field id');
  }
  if (len !== 1 && len !== 2 && len !== 4 && len !== 8) {
    decodeFail('insert record map key has invalid field id width');
  }
  const bytes = cursor.take(len);
  let fieldId = 0n;
  for (let shift = 0; shift < bytes.length; shift += 1) {
    fieldId |= BigInt(bytes[shift]!) << BigInt(shift * 8);
  }
  const canonical =
    len === 1
      ? fieldId !== 0n
      : len === 2
        ? fieldId > 0xffn
        : len === 4
          ? fieldId > 0xffffn
          : fieldId > 0xffff_ffffn;
  if (!canonical) {
    decodeFail('insert record map key is not canonically encoded');
  }
  return fieldId;
}

/** The literal storage walk (`walk_storage_value`): no extension markers. */
function walkStorageValue(record: Uint8Array): void {
  const cursor = new RawCursor(record);
  const first = readFrame(cursor);
  const stack: StorageFrame[] = [];
  pushStorageFrame(stack, first);
  for (;;) {
    const frame = stack[stack.length - 1];
    if (frame === undefined) {
      if (cursor.pos !== record.length) {
        decodeFail('trailing bytes after the insert record value');
      }
      return;
    }
    if (frame.remaining === 0) {
      stack.pop();
      continue;
    }
    if (frame.seen !== null && frame.remaining % 2 === 0) {
      const fieldId = readStorageKey(cursor);
      if (frame.seen.includes(fieldId)) {
        decodeFail('duplicate insert record field id');
      }
      frame.seen.push(fieldId);
      frame.remaining -= 1;
      continue;
    }
    frame.remaining -= 1;
    pushStorageFrame(stack, readFrame(cursor));
  }
}

/** The EXT +1 operand walk (`walk_ext_operand` + the typed re-decode of
 * `types.rs` lines 415-427): the envelope is checked structurally, the
 * payload must be exactly one strict numeric executable `FilterValue`. */
function walkExtOperand(cursor: RawCursor): void {
  const marker = cursor.peek();
  cursor.take(1);
  let len: number;
  if (marker === 0xc7) {
    len = cursor.take(1)[0]!;
  } else if (marker === 0xc8) {
    len = (cursor.take(1)[0]! << 8) | cursor.take(1)[0]!;
  } else if (marker === 0xc9) {
    len = declaredLen32(cursor);
  } else if (marker >= 0xd4 && marker <= 0xd8) {
    len = 1 << (marker - 0xd4);
  } else {
    decodeFail('malformed insert record operand header');
  }
  const typeByte = cursor.take(1)[0]!;
  if (typeByte !== INSERT_OPERAND_EXTENSION_TAG) {
    decodeFail('unexpected extension tag in insert record');
  }
  const payload = cursor.take(len);
  const reader = new StrictReader(payload);
  const operand = getAdapter('FilterValue').read(reader, SLICE_DEPTH_BUDGET);
  reader.finish();
  if (!validTemplateTopLevelOperand(operand)) {
    decodeFail('operand node is not valid in this insert-record context');
  }
}

/** The template walk (`walk_template_storage_value`): storage semantics plus
 * exactly one extension — a legal EXT +1 executable operand at any value
 * position. */
function walkTemplateStorageValue(record: Uint8Array): void {
  const cursor = new RawCursor(record);
  const firstMarker = cursor.peek();
  const stack: StorageFrame[] = [];
  if ((firstMarker >= 0xc7 && firstMarker <= 0xc9) || (firstMarker >= 0xd4 && firstMarker <= 0xd8)) {
    walkExtOperand(cursor);
  } else {
    pushStorageFrame(stack, readFrame(cursor));
  }
  for (;;) {
    const frame = stack[stack.length - 1];
    if (frame === undefined) {
      if (cursor.pos !== record.length) {
        decodeFail('trailing bytes after the insert record value');
      }
      return;
    }
    if (frame.remaining === 0) {
      stack.pop();
      continue;
    }
    if (frame.seen !== null && frame.remaining % 2 === 0) {
      const fieldId = readStorageKey(cursor);
      if (frame.seen.includes(fieldId)) {
        decodeFail('duplicate insert record field id');
      }
      frame.seen.push(fieldId);
      frame.remaining -= 1;
      continue;
    }
    frame.remaining -= 1;
    const marker = cursor.peek();
    if ((marker >= 0xc7 && marker <= 0xc9) || (marker >= 0xd4 && marker <= 0xd8)) {
      walkExtOperand(cursor);
    } else {
      pushStorageFrame(stack, readFrame(cursor));
    }
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** Port of `valid_template_operand` (`types.rs` lines 458-484) over the
 * named-form FilterValue of the C4e adapter: a `$ref` (FieldRef) is admitted
 * only inside a `$fn` argument list. */
function validTemplateOperand(value: unknown, allowRef: boolean, depth: number): boolean {
  if (depth > INSERT_TEMPLATE_MAX_WALK_DEPTH) return false;
  if (!isRecord(value) || typeof value['variant'] !== 'string') return false;
  switch (value['variant']) {
    case 'FieldRef':
      return allowRef;
    case 'FnCall': {
      const call = value['call'];
      if (typeof call === 'string') return true;
      return isRecord(call) && Array.isArray(call['args']) &&
        (call['args'] as unknown[]).every((arg) => validTemplateOperand(arg, true, depth + 1));
    }
    case 'Array':
      return Array.isArray(value['value']) &&
        (value['value'] as unknown[]).every((item) => validTemplateOperand(item, false, depth + 1));
    case 'Expr': {
      const expr = value['expr'];
      return isRecord(expr) && Array.isArray(expr['args']) &&
        (expr['args'] as unknown[]).every((arg) => validTemplateOperand(arg, false, depth + 1));
    }
    case 'Cond': {
      const cond = value['cond'];
      return isRecord(cond) &&
        validTemplateOperand(cond['then'], false, depth + 1) &&
        validTemplateOperand(cond['else'], false, depth + 1);
    }
    default:
      return true;
  }
}

/** Port of `valid_template_top_level_operand` (`types.rs` lines 494-503). */
function validTemplateTopLevelOperand(value: unknown): boolean {
  if (!isRecord(value)) return false;
  const executable = ['QueryRef', 'FnCall', 'Expr', 'Cond', 'Param', 'Reactive'].includes(value['variant'] as string);
  return executable && validTemplateOperand(value, false, 0);
}

/** The shared `validate_insert_record` (`types.rs` lines 331-338): the
 * literal fast path, otherwise the strict template rules. Throws the
 * `decode` class on every refusal. */
export function validateInsertRecord(record: Uint8Array): void {
  try {
    walkStorageValue(record);
    return;
  } catch {
    // fall through to the template rules
  }
  walkTemplateStorageValue(record);
}

/** Validate every `records_idmsgpack` element of an `InsertOp`. Absent/empty
 * members are skipped exactly like the Rust `skip_serializing_if` (an absent
 * member carries nothing to validate). */
export function validateInsertOpRecords(records: unknown): void {
  if (records === undefined || records === null) {
    return;
  }
  if (!Array.isArray(records)) {
    decodeFail('records_idmsgpack requires an array of record BINs');
  }
  for (const record of records) {
    if (!(record instanceof Uint8Array)) {
      decodeFail('records_idmsgpack requires an array of record BINs');
    }
    validateInsertRecord(record);
  }
}
