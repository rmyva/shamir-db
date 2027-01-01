/**
 * The `TransactionInfo` adapter (round C4c-2 item 4): the hand-written serde
 * of `crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs`
 * (declaration lines 9-65, the permissive `Fields` Deserialize lines 183-215),
 * pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * batch_side/transaction_info_tests.rs` (all goldens and rejects).
 *
 * Wire rule (declaration-index keyed map, PERMISSIVE on unknown ids):
 * - the value is a MessagePack map whose keys are the declaration-index
 *   member ids `0=tx_id, 1=status, 2=reason, 3=abort_code, 4=error,
 *   5=snapshot_version, 6=commit_version, 7=materialized, 8=visibility`
 *   (oracle line 81: "optional ids 2-6 and visibility id 8 are absent;
 *   materialized id 7 always serializes");
 * - unlike `DurabilityOverride`, the generated `Fields` struct has NO
 *   `deny_unknown_fields`: an unknown id is SKIPPED (its value still fully
 *   parsed) and decode succeeds (oracle lines 141-149: `{9: nil}` decodes to
 *   `minimal()`);
 * - a repeated id, known or unknown, is a `decode` error: Rust StrictIds
 *   records every id before the visitor can skip its value;
 * - `tx_id` (id 0) and `status` (id 1) are REQUIRED: absence is
 *   `missing_field` — the `decode` class (oracle `missing_status` lines
 *   117-131); every other member resolves a missing entry to its Rust
 *   default (`Option` → None, `materialized` → `default_materialized()`
 *   = `true`, oracle lines 93-101);
 * - ids 2-6 and 8 carry `skip_serializing_if = "Option::is_none"` on
 *   Serialize: a `None` member is OMITTED (never nil); `materialized` (id 7)
 *   has NO skip attribute and is ALWAYS written, `false` included (oracle
 *   line 81, POPULATED bytes end `07 c2`);
 * - `visibility` (id 8) is `Option<VisibilityState>`: the SOME value rides
 *   the shared slice codec (`SLICE_CODEC.read/write` of `root/nested.ts`,
 *   whose `SLICE_EXT_ENUMS` table owns `VisibilityState`) — the unit variant
 *   `Visible` is the bare id `00` and the struct variant `Pending` the
 *   one-entry map `{1: {0: visible_through, 1: blocking_version, 2: reason}}`
 *   (oracle lines 204-245); the named-form value is the codec's
 *   `'visible'` / `{ variant: 'pending', ... }` shape.
 *
 * Post-decode `validate()` (transaction_info.rs lines 162-172, enforced by
 * the hand-written `Deserialize` via `Error::custom` — therefore the
 * `decode` class, oracle lines 160-187):
 * - `committed` requires SOME `visibility` and NO `reason`, and the
 *   visibility itself must satisfy `VisibilityState::validate` — the unit
 *   variant `Visible` is always valid and the struct variant `Pending`
 *   enforces `blocking_version == visible_through + 1` (visibility_state.rs
 *   lines 25-40); every other named form fails closed;
 * - `aborted` requires NO `visibility`;
 * - `indeterminate` requires NO `visibility`, NO `reason`, and SOME
 *   `commit_version`;
 * - any other `status` string fails; `abort_code` never affects validity.
 * The ENCODE side mirrors the plain `Serialize` derive and never validates.
 *
 * Rejections (all the `decode` class unless stated): a scalar or truncated
 * map, a positional array (`positional-struct`, oracle line 121), a wrong
 * member value type, a duplicate known id, a missing `tx_id`/`status`, and
 * every `validate()` failure above. Trailing bytes stay the caller's
 * `reader.finish()` duty.
 *
 * Named-form TS value: `{ tx_id, status, reason?, abort_code?, error?,
 * snapshot_version?, commit_version?, materialized?, visibility? }` with the
 * u64 members as non-negative `number`/`bigint`, `materialized` defaulting
 * to `true` when absent, and absent `None` members omitted (decode yields
 * `null` for them).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';
import { readWireFault, writeWireFault, type GrantWireFault } from '../c4k/subscription/grant.js';

/** The member count the generated `SLICE_ADAPTERS` row pins (`members: 9`). */
const MEMBER_COUNT = 9;

/** Index of the always-serialized `materialized` member. */
const MATERIALIZED_ID = 7;

/** Index of the slice-codec member `visibility`. */
const VISIBILITY_ID = 8;

/**
 * One named-form adapter frame. Absent keys are the Rust `None`s (and the
 * `materialized` default); `null`/absent optionals decode/encode as omitted.
 */
export interface TransactionInfoValue {
  tx_id: number | bigint;
  status: string;
  reason?: GrantWireFault | null;
  abort_code?: number | bigint | null;
  error?: GrantWireFault | null;
  snapshot_version?: number | bigint | null;
  commit_version?: number | bigint | null;
  materialized?: boolean;
  visibility?: unknown;
}

/** `Option::is_none` on the named-form side: absent and null are both None. */
function isNone(raw: unknown): boolean {
  return raw === null || raw === undefined;
}

function readOptionalU64(reader: StrictReader): bigint | null {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return null;
  }
  return reader.readU64();
}

/** An optional fault is nil or a numeric WireFault; reply decoding is future-aware. */
function readOptionalWireFault(reader: StrictReader): GrantWireFault | null {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return null;
  }
  return readWireFault(reader, 0, true);
}

/** The numeric `TransactionStatus` ids (transaction_info.rs lines 15-44). */
const STATUS_NAMES: readonly string[] = ['committed', 'aborted', 'indeterminate'];

function readStatus(reader: StrictReader): string {
  const id = reader.readU64();
  const name = STATUS_NAMES[Number(id)];
  if (name === undefined) {
    throw new WireStrictError('decode', `TransactionInfo: unknown transaction status ${id}`);
  }
  return name;
}

function writeStatus(writer: WireWriter, status: string): void {
  const id = STATUS_NAMES.indexOf(status);
  if (id < 0) throw new TypeError('TransactionInfo status requires "committed" | "aborted" | "indeterminate"');
  writer.writeUnsigned(BigInt(id));
}

/**
 * The v3 metadata contract (transaction_info.rs lines 162-172) including the
 * nested `VisibilityState::validate` arithmetic (visibility_state.rs lines
 * 25-40). `abort_code` is advisory and never affects the verdict.
 */
export function validateTransactionInfo(value: TransactionInfoValue): void {
  const fail = (): never => {
    throw new WireStrictError('decode', 'TransactionInfo: malformed transaction visibility metadata');
  };
  const visibility = value.visibility;
  const pendingArithmetic = (): void => {
    // `VisibilityState::validate` (visibility_state.rs lines 25-39): the unit
    // variant `Visible` validates trivially; only `Pending` carries the
    // arithmetic. Any other named form fails closed.
    if (visibility === 'visible') return;
    if (typeof visibility !== 'object' || visibility === null || Array.isArray(visibility)) fail();
    const record = visibility as Record<string, unknown>;
    if (record['variant'] !== 'pending') fail();
    const through = BigInt(record['visible_through'] as number | bigint);
    const blocking = BigInt(record['blocking_version'] as number | bigint);
    if (through + 1n !== blocking) {
      fail();
    }
  };
  if (value.status === 'committed') {
    if (isNone(visibility) || !isNone(value.reason)) fail();
    // The visibility itself must satisfy its own contract (the Rust
    // `visibility.validate()` arm). The slice codec already rejected
    // out-of-table variant ids and wrong member types.
    pendingArithmetic();
    return;
  }
  if (value.status === 'aborted') {
    if (!isNone(visibility)) fail();
    return;
  }
  if (value.status === 'indeterminate') {
    if (!isNone(visibility) || !isNone(value.reason) || isNone(value.commit_version)) fail();
    return;
  }
  fail();
}

/** Named-form u64 check shared by read-time and write-time callers. */
function checkU64(raw: unknown, name: string): bigint {
  if (typeof raw === 'number') {
    if (!Number.isSafeInteger(raw) || raw < 0) throw new TypeError(`TransactionInfo ${name} requires a non-negative safe integer or bigint`);
    return BigInt(raw);
  }
  if (typeof raw === 'bigint') {
    if (raw < 0n || raw > 0xffff_ffff_ffff_ffffn) {
      throw new TypeError(`TransactionInfo ${name} must fit an unsigned 64-bit integer`);
    }
    return raw;
  }
  throw new TypeError(`TransactionInfo ${name} requires a number or bigint`);
}

export const TRANSACTION_INFO_ADAPTER: WireDictAdapter = {
  typeName: 'TransactionInfo',

  read(reader, budget, tolerant = reader.tolerant) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'TransactionInfo: nested slice depth budget exceeded');
    }
    // The struct site header (`entry.rs` struct path): a positional array
    // keeps the `positional-struct` class, a scalar is `decode`, truncation
    // stays `decode` (oracle lines 116-139). The scalar is `decode` because
    // `StrictIds::deserialize_struct` only special-cases positional arrays
    // (`strict_ids.rs:91-110`) — remap the header reader's `invalid-shape`
    // like `readStructPayload` does.
    let count: number;
    try {
      count = reader.readStructHeader();
    } catch (error) {
      if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
        throw new WireStrictError('decode', 'TransactionInfo: wire struct must be a keyed map, not a scalar');
      }
      throw error;
    }
    const value: TransactionInfoValue = {
      tx_id: 0n,
      status: 'committed',
      reason: null,
      abort_code: null,
      error: null,
      snapshot_version: null,
      commit_version: null,
      materialized: true,
      visibility: null,
    };
    const seen: boolean[] = [false, false, false, false, false, false, false, false, false];
    const unknownSeen = new Set<number | bigint>();
    let requiredSeen = 0;
    // Iterate EXACTLY the declared entry count: an unknown id consumes one
    // entry too, so counting only emitted known ids would re-enter the loop
    // after the header's entries and read past the map.
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('TransactionInfo member id');
      if (typeof id !== 'number' || id >= MEMBER_COUNT) {
        // Unknown ids are skipped, but StrictIds still refuses duplicates.
        if (unknownSeen.has(id)) {
          throw new WireStrictError('decode', 'TransactionInfo: duplicate member id ' + String(id));
        }
        unknownSeen.add(id);
        // The skip bound is the TOTAL physical ledger (every enclosing
        // container charges MAX_RAW_WIRE_DEPTH), independent of the slice
        // graph budget.
        reader.skipUnknownValue('TransactionInfo unknown member');
        continue;
      }
      if (seen[id]!) {
        throw new WireStrictError('decode', `TransactionInfo: duplicate member id ${id}`);
      }
      seen[id] = true;
      if (id === 0 || id === 1) requiredSeen += 1;
      switch (id) {
        case 0:
          value.tx_id = reader.readU64();
          break;
        case 1:
          value.status = readStatus(reader);
          break;
        case 2:
          value.reason = readOptionalWireFault(reader);
          break;
        case 3:
          value.abort_code = readOptionalU64(reader);
          break;
        case 4:
          value.error = readOptionalWireFault(reader);
          break;
        case 5:
          value.snapshot_version = readOptionalU64(reader);
          break;
        case 6:
          value.commit_version = readOptionalU64(reader);
          break;
        case MATERIALIZED_ID:
          value.materialized = reader.readBool();
          break;
        default:
          // The `Option<VisibilityState>` member: an explicit nil is `None`;
          // the SOME value rides the shared slice codec.
          if (reader.peekByte() === 0xc0) {
            reader.readNil();
            value.visibility = null;
          } else {
            // Lane #2618: the reply context rides into the visibility, so
            // an unknown member inside `VisibilityState::Pending` is
            // skipped by the slice codec instead of refused.
            value.visibility = sliceCodec().read(reader, 'VisibilityState', budget, tolerant);
          }
          break;
      }
    }
    if (requiredSeen < 2) {
      throw new WireStrictError('decode', 'TransactionInfo: missing required member tx_id/status');
    }
    // Absent members already hold their Rust defaults from the initializer
    // above: `materialized` → `default_materialized()` = `true` (oracle
    // lines 93-101); absent Option members are `None` (`null`).
    // The hand-written `Deserialize` enforces the v3 contract via
    // `Error::custom` — the `decode` class (oracle lines 160-187).
    validateTransactionInfo(value);
    return value;
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'TransactionInfo: nested slice depth budget exceeded');
    }
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('TransactionInfo requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (
        key !== 'tx_id' &&
        key !== 'status' &&
        key !== 'reason' &&
        key !== 'abort_code' &&
        key !== 'error' &&
        key !== 'snapshot_version' &&
        key !== 'commit_version' &&
        key !== 'materialized' &&
        key !== 'visibility'
      ) {
        throw new TypeError(`TransactionInfo named-form value has undeclared field "${key}"`);
      }
    }
    const txId = record['tx_id'];
    if (txId === undefined) {
      throw new TypeError('TransactionInfo named-form value requires "tx_id"');
    }
    const status = record['status'];
    if (status === undefined) {
      throw new TypeError('TransactionInfo named-form value requires "status"');
    }

    // The plain `Serialize` derive: ids 2-6 and 8 skip a `None`, id 7 is
    // ALWAYS written (defaulting to true when absent), and the map header
    // counts exactly the entries emitted (oracle lines 20-27, 80-82).
    const reason = record['reason'];
    const abortCode = record['abort_code'];
    const error = record['error'];
    const snapshotVersion = record['snapshot_version'];
    const commitVersion = record['commit_version'];
    const materialized = record['materialized'] === undefined ? true : record['materialized'];
    const visibility = record['visibility'];
    let emitted = 2;
    // Id 7 (`materialized`) has NO skip attribute and is ALWAYS written.
    emitted += 1;
    if (!isNone(reason)) emitted += 1;
    if (!isNone(abortCode)) emitted += 1;
    if (!isNone(error)) emitted += 1;
    if (!isNone(snapshotVersion)) emitted += 1;
    if (!isNone(commitVersion)) emitted += 1;
    if (!isNone(visibility)) emitted += 1;
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(0);
    writer.writeUnsigned(checkU64(txId, 'tx_id'));
    writer.writeUnsigned(1);
    writeStatus(writer, status as string);
    if (!isNone(reason)) {
      if (typeof reason !== 'object' || reason === null) throw new TypeError('TransactionInfo reason requires a WireFault object');
      writer.writeUnsigned(2);
      writeWireFault(writer, reason as GrantWireFault, 0);
    }
    if (!isNone(abortCode)) {
      writer.writeUnsigned(3);
      writer.writeUnsigned(checkU64(abortCode, 'abort_code'));
    }
    if (!isNone(error)) {
      if (typeof error !== 'object' || error === null) throw new TypeError('TransactionInfo error requires a WireFault object');
      writer.writeUnsigned(4);
      writeWireFault(writer, error as GrantWireFault, 0);
    }
    if (!isNone(snapshotVersion)) {
      writer.writeUnsigned(5);
      writer.writeUnsigned(checkU64(snapshotVersion, 'snapshot_version'));
    }
    if (!isNone(commitVersion)) {
      writer.writeUnsigned(6);
      writer.writeUnsigned(checkU64(commitVersion, 'commit_version'));
    }
    writer.writeUnsigned(MATERIALIZED_ID);
    if (typeof materialized !== 'boolean') {
      throw new TypeError('TransactionInfo materialized requires a boolean');
    }
    writer.writeBool(materialized);
    if (!isNone(visibility)) {
      writer.writeUnsigned(VISIBILITY_ID);
      sliceCodec().write(writer, 'VisibilityState', visibility, budget);
    }
  },
};
