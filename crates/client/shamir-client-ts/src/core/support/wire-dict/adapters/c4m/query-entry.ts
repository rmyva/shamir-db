/**
 * The `QueryEntry` adapter (round C4m, task #2030): one alias entry of the
 * `BatchRequest.queries` map (`crates/query/shamir-query-types/src/
 * ops/batch/ops/query_entry.rs`, the mode-aware serde pair). Pinned by the
 * converted oracles `converted/roots_side/execute_oracle_tests.rs`
 * (`frame_a_numeric` 504-556: entries "r"/"i"/"w", `frame_c_numeric`
 * 590-617: keys {0, 1, 3}) and `request_tests.rs` 620-748.
 *
 * Numeric wire rule (the wire branch writes `op` as an ordinary field of id
 * 0 followed by the options by declaration index) — a member-id keyed map
 * `0=op, 1=return_result, 2=after, 3=when, 4=abort_on_skip`
 * (`WireEntryOwned` `deny_unknown_fields`): `op` and `return_result` are
 * ALWAYS written; `after` skips an empty array, `when` skips a `None` and
 * `abort_on_skip` skips a `false`. An absent member decodes through its
 * Rust default (`return_result` true, `after` `[]`, `when` null,
 * `abort_on_skip` false); `op` has no default — a missing member is the
 * `decode` class.
 *
 * Named-form TS value: `{ op, return_result, after, when, abort_on_skip }`
 * where `op` is the `BatchOp` adapter's discriminated value.
 */

import { WireStrictError } from '../../primitives/errors.js';
import { type StrictReader } from '../../primitives/reader.js';
import { type WireWriter } from '../../primitives/writer.js';
import { sliceCodec } from '../slice-codec.js';
import type { WireDictAdapter } from '../adapter.js';

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `QueryEntry: ${message}`);
}

function readWireStructHeader(reader: StrictReader): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw decodeError('wire struct must be a keyed map, not a scalar');
    }
    throw error;
  }
}

function isNone(raw: unknown): boolean {
  return raw === null || raw === undefined;
}

/** The `after` member: a `Vec<OpSlot>` (empty = the skip hole); the TS named
 * side carries each slot as its decimal string. */
function readSlotArray(reader: StrictReader): string[] {
  const count = reader.readArrayHeader();
  const items: string[] = [];
  for (let i = 0; i < count; i += 1) items.push(String(reader.readU64()));
  return items;
}

/** One decimal OpSlot entry of `after` (the bridge's lowered form). */
function slotEntry(item: unknown): bigint {
  const raw = typeof item === 'number' ? String(item) : item;
  if (typeof raw !== 'string' || !/^\d+$/.test(raw)) {
    throw new TypeError('QueryEntry after requires decimal operation-slot entries');
  }
  return BigInt(raw);
}

export const QUERY_ENTRY_ADAPTER: WireDictAdapter = {
  typeName: 'QueryEntry',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('QueryEntry member id');
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= 5) {
        throw decodeError(`denies the unknown member index ${String(id)}`);
      }
      if (seen.has(id)) throw decodeError(`duplicate member index ${id}`);
      seen.add(id);
      switch (id) {
        case 0:
          values.set(id, sliceCodec().read(reader, 'BatchOp', budget));
          break;
        case 1:
          values.set(id, reader.readBool());
          break;
        case 2:
          values.set(id, readSlotArray(reader));
          break;
        case 3:
          values.set(id, reader.peekByte() === 0xc0 ? (reader.readNil(), null) : sliceCodec().read(reader, 'Filter', budget));
          break;
        default:
          values.set(id, reader.readBool());
          break;
      }
    }
    if (!seen.has(0)) {
      // serde `missing_field` on `op` — no Rust default exists.
      throw decodeError('missing required member (op)');
    }
    return {
      op: values.get(0),
      return_result: values.get(1) ?? true,
      after: values.get(2) ?? [],
      when: values.get(3) ?? null,
      abort_on_skip: values.get(4) ?? false,
    };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('QueryEntry requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'op' && key !== 'return_result' && key !== 'after' && key !== 'when' && key !== 'abort_on_skip') {
        throw new TypeError(`QueryEntry named-form value has undeclared field "${key}"`);
      }
    }
    if (record['op'] === undefined) throw new TypeError('QueryEntry named-form value requires "op"');
    const after = record['after'] ?? [];
    if (!Array.isArray(after)) {
      throw new TypeError('QueryEntry after requires an array of decimal operation slots');
    }
    const entries: { index: number; write: () => void }[] = [
      { index: 0, write: () => sliceCodec().write(writer, 'BatchOp', record['op'], budget) },
      { index: 1, write: () => writer.writeBool(record['return_result'] !== false) },
    ];
    if ((after as string[]).length > 0) {
      entries.push({
        index: 2,
        write: () => {
          writer.writeArrayHeader((after as unknown[]).length);
          for (const item of after as unknown[]) writer.writeUnsigned(slotEntry(item));
        },
      });
    }
    if (!isNone(record['when'])) {
      entries.push({ index: 3, write: () => sliceCodec().write(writer, 'Filter', record['when'], budget) });
    }
    if (record['abort_on_skip'] === true) {
      entries.push({ index: 4, write: () => writer.writeBool(true) });
    }
    writer.writeMapHeader(entries.length);
    for (const { index, write } of entries) {
      writer.writeUnsigned(index);
      write();
    }
  },
};
