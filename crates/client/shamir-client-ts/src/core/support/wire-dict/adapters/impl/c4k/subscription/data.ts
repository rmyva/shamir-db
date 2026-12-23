/**
 * The inner `SubscriptionData` union (report 451 §2) — the explicit
 * root inside an Event push's bin (task #2030, lane 3).
 *
 * Numeric wire rule: a one-entry map `{variant: payload}` —
 * 0 Records `{0 table:str, 1 op:Put=0/Delete=1, 2 key:DVal,
 * 3 value?:DVal, 4 commit_version:u64, 5 source_ordinal:u64,
 * 6 incarnation?:[u8;16]}` (Keys id 5)
 * (absent vs PRESENT nil user value preserved via member presence;
 * Put without value is legal), 1 Keys `{0,1,2` same, `3
 * commit_version:u64, 4 source_ordinal:u64}`, NO value field, 2
 * ReactiveSuccess (the BARE numeric `BatchResponse`, not a DB root), 3
 * ReactiveError `{0 error: WireFault}` — the shared numeric WireFault
 * frame of `wire/scalars/wire_fault.rs`: required code 0..=59, optional
 * repo/path/op_trace/row_index/column/iteration_index/grammar_member/
 * numeric_limit and one-level leaf faults, validated like the Rust
 * `WireFault::validate`. Snapshot rows reuse 0/1
 * with commit_version 0. Trailing bytes, empty payloads, bad op
 * tags, wrong Records/Keys field sets and DB-root-wrapped reactive
 * bodies are refused. User data (key/value) is the DVal row-value tree:
 * document maps keep the canonical FieldId BIN keys raw (`c4 01 01`),
 * never UTF-8-collapsed to string keys.
 */

// The reactive payloads decode through the c4l `BatchResponse` adapter,
// which resolves the root slice codec lazily (fail-closed when unpublished):
// importing the wire dictionary root here publishes it before any decode
// (`root/index` re-exports `root/nested`, the publisher).
import '../../../../root/index.js';
import { WireStrictError } from '../../../../primitives/errors.js';
import { SLICE_DEPTH_BUDGET, StrictReader } from '../../../../primitives/reader.js';
import { WireWriter } from '../../../../primitives/writer.js';
import { readDVal, writeDVal } from '../../c4e/dval.js';
import { BATCH_RESPONSE_ADAPTER } from '../../c4l/batch-response.js';
import { readChecksum16 } from '../typed-reply-shared.js';
import { readWireFault, writeWireFault, type GrantWireFault } from './grant.js';
import { normalizeU64, type SubId } from './ids.js';


export const RECORDS_TAG = 0;
export const KEYS_TAG = 1;
export const REACTIVE_SUCCESS_TAG = 2;
export const REACTIVE_ERROR_TAG = 3;

const FIELD_TABLE = 0;
const FIELD_OP = 1;
const FIELD_KEY = 2;
const FIELD_VALUE = 3;
const FIELD_COMMIT_VERSION = 4;
const FIELD_SOURCE_ORDINAL_RECORDS = 5;
const FIELD_SOURCE_ORDINAL_KEYS = 4;
const FIELD_INCARNATION_RECORDS = 6;
const FIELD_INCARNATION_KEYS = 5;
const FIELD_ERROR = 0;

export type SubscriptionDataOp = 'put' | 'delete';

/** Decoded Records variant; `valuePresent` distinguishes nil from absent. */
export interface SubscriptionRecord {
  readonly variant: 'records';
  readonly table: string;
  readonly op: SubscriptionDataOp;
  readonly key: unknown;
  readonly value?: unknown;
  readonly valuePresent: boolean;
  readonly commitVersion: SubId;
  readonly sourceOrdinal: SubId;
  /** The table's incarnation; only when the subscription asked for it. */
  readonly incarnation?: Uint8Array;
}

/** Decoded Keys variant (no value member, ever). */
export interface SubscriptionKeyRecord {
  readonly variant: 'keys';
  readonly table: string;
  readonly op: SubscriptionDataOp;
  readonly key: unknown;
  readonly commitVersion: SubId;
  readonly sourceOrdinal: SubId;
  readonly incarnation?: Uint8Array;
}

/** Decoded ReactiveSuccess variant (the bare BatchResponse named form). */
export interface SubscriptionReactiveSuccess {
  readonly variant: 'reactive-success';
  readonly response: unknown;
}

/** Decoded ReactiveError variant (the full numeric WireFault frame). */
export interface SubscriptionReactiveError {
  readonly variant: 'reactive-error';
  readonly error: GrantWireFault;
}

export type SubscriptionData =
  | SubscriptionRecord
  | SubscriptionKeyRecord
  | SubscriptionReactiveSuccess
  | SubscriptionReactiveError;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `subscription data: ${message}`);
}

function readOpField(reader: StrictReader): SubscriptionDataOp {
  const op = reader.readU64();
  if (op === 0n) return 'put';
  if (op === 1n) return 'delete';
  throw decodeError(`${op} is not a ChangeOpKind tag`);
}

/** Row variant body: Records (withValue, version id 4) or Keys (id 3). */
function readRowBody(
  reader: StrictReader,
  withValue: boolean,
  what: string,
): { table: string; op: SubscriptionDataOp; key: unknown; value?: unknown; valuePresent: boolean; commitVersion: SubId; sourceOrdinal: SubId; incarnation?: Uint8Array } {
  const versionField = withValue ? FIELD_COMMIT_VERSION : 3;
  const sourceField = withValue ? FIELD_SOURCE_ORDINAL_RECORDS : FIELD_SOURCE_ORDINAL_KEYS;
  const incarnationField = withValue ? FIELD_INCARNATION_RECORDS : FIELD_INCARNATION_KEYS;
  const maxField = incarnationField;
  const count = reader.readMapHeader();
  const seen = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const id = reader.readIdentifier(`${what} field id`);
    if (typeof id !== 'number' || id < 0 || id > maxField) {
      throw decodeError(`${what} has no field id ${id}`);
    }
    if (seen.has(id)) throw decodeError(`duplicate ${what} field id ${id}`);
    if (id === FIELD_TABLE) {
      seen.set(id, reader.readStr());
    } else if (id === incarnationField) {
      seen.set(id, readChecksum16(reader, `${what} incarnation`));
    } else if (id === FIELD_OP) {
      seen.set(id, readOpField(reader));
    } else if (id === FIELD_KEY) {
      seen.set(id, readDVal(reader, what));
    } else if (id === FIELD_VALUE && withValue) {
      // Field 3 is the VALUE of Records but the VERSION of Keys: for
      // Keys it falls through to the unsigned read below, never a
      // value-slot refusal.
      seen.set(id, readDVal(reader, what));
    } else {
      seen.set(id, reader.readU64());
    }
  }
  if (!seen.has(FIELD_TABLE)) throw decodeError(`${what} requires field 0 (table)`);
  if (!seen.has(FIELD_OP)) throw decodeError(`${what} requires field 1 (op)`);
  if (!seen.has(FIELD_KEY)) throw decodeError(`${what} requires field 2 (key)`);
  if (!seen.has(versionField)) throw decodeError(`${what} requires the commit_version field`);
  if (!seen.has(sourceField)) throw decodeError(`${what} requires the source_ordinal field`);
  const value = seen.get(FIELD_VALUE);
  const incarnation = seen.get(incarnationField) as Uint8Array | undefined;
  return {
    table: seen.get(FIELD_TABLE) as string,
    op: seen.get(FIELD_OP) as SubscriptionDataOp,
    key: seen.get(FIELD_KEY),
    ...(withValue && value !== undefined ? { value } : {}),
    valuePresent: withValue && value !== undefined,
    commitVersion: normalizeU64(seen.get(versionField) as bigint),
    sourceOrdinal: normalizeU64(seen.get(sourceField) as bigint),
    ...(incarnation === undefined ? {} : { incarnation }),
  };
}

/** Reader-positioned union decode; the caller owns the extent check. */
export function decodeSubscriptionDataReader(reader: StrictReader): SubscriptionData {
  const count = reader.readMapHeader();
  if (count !== 1) {
    throw decodeError(`subscription data union must be a one-entry map, got ${count}`);
  }
  const tag = reader.readIdentifier('subscription data variant');
  if (typeof tag !== 'number' || tag < RECORDS_TAG || tag > REACTIVE_ERROR_TAG) {
    throw decodeError(`${tag} is not a SubscriptionData variant`);
  }
  if (tag === RECORDS_TAG) {
    return { variant: 'records', ...readRowBody(reader, true, 'SubscriptionRecord') };
  }
  if (tag === KEYS_TAG) {
    return { variant: 'keys', ...readRowBody(reader, false, 'SubscriptionKeyRecord') };
  }
  if (tag === REACTIVE_SUCCESS_TAG) {
    return {
      variant: 'reactive-success',
      response: BATCH_RESPONSE_ADAPTER.read(reader, SLICE_DEPTH_BUDGET),
    };
  }
  const errorCount = reader.readMapHeader();
  if (errorCount !== 1) throw decodeError('ReactiveError must carry exactly one field');
  const errorId = reader.readIdentifier('ReactiveError field id');
  if (errorId !== FIELD_ERROR) throw decodeError(`ReactiveError has no field id ${errorId}`);
  // data.rs 102-107: the member is the FULL validated WireFault frame
  // (wire/scalars/wire_fault.rs 486-545), not a bare code.
  return { variant: 'reactive-error', error: readWireFault(reader, 0) };
}

/**
 * Strict decode of one complete inner bin payload. An empty bin is not
 * a complete payload; trailing bytes are refused.
 */
export function decodeSubscriptionData(bytes: Uint8Array): SubscriptionData {
  const reader = new StrictReader(bytes);
  const data = decodeSubscriptionDataReader(reader);
  reader.finish();
  return data;
}

/** Canonical encode of the union. */
export function encodeSubscriptionData(data: SubscriptionData): Uint8Array {
  const writer = new WireWriter();
  if (data.variant === 'records' || data.variant === 'keys') {
    const withValue = data.variant === 'records';
    writer.writeMapHeader(1);
    writer.writeUnsigned(withValue ? RECORDS_TAG : KEYS_TAG);
    // Rust rows are 5-entry maps (0 table, 1 op, 2 key, 4|3 commit_version,
    // 5|4 source_ordinal); a present Records value adds id 3, an
    // incarnation id 6|5.
    let emitted = 5;
    if (withValue && data.valuePresent) emitted += 1;
    if (data.incarnation !== undefined) emitted += 1;
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(FIELD_TABLE);
    writer.writeStr(data.table);
    writer.writeUnsigned(FIELD_OP);
    writer.writeUnsigned(data.op === 'put' ? 0 : 1);
    writer.writeUnsigned(FIELD_KEY);
    writeDVal(writer, data.key, 'SubscriptionData key');
    if (withValue && data.valuePresent) {
      writer.writeUnsigned(FIELD_VALUE);
      writeDVal(writer, data.value, 'SubscriptionData value');
    }
    writer.writeUnsigned(withValue ? FIELD_COMMIT_VERSION : 3);
    writer.writeUnsigned(data.commitVersion);
    writer.writeUnsigned(withValue ? FIELD_SOURCE_ORDINAL_RECORDS : FIELD_SOURCE_ORDINAL_KEYS);
    writer.writeUnsigned(data.sourceOrdinal);
    if (data.incarnation !== undefined) {
      writer.writeUnsigned(withValue ? FIELD_INCARNATION_RECORDS : FIELD_INCARNATION_KEYS);
      writer.writeArrayHeader(data.incarnation.length);
      for (const byte of data.incarnation) writer.writeUnsigned(byte);
    }
  } else if (data.variant === 'reactive-success') {
    writer.writeMapHeader(1);
    writer.writeUnsigned(REACTIVE_SUCCESS_TAG);
    BATCH_RESPONSE_ADAPTER.write(writer, data.response, SLICE_DEPTH_BUDGET);
  } else {
    writer.writeMapHeader(1);
    writer.writeUnsigned(REACTIVE_ERROR_TAG);
    writer.writeMapHeader(1);
    writer.writeUnsigned(FIELD_ERROR);
    // ReactiveError `{0: WireFault}` (data.rs 102-107): the member is the
    // full frame, validated like the Rust Serialize (wire_fault.rs 442).
    writeWireFault(writer, data.error, 0);
  }
  return writer.finish();
}
