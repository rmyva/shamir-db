/**
 * The `SubscribeOp` adapter (round C4m, task #2030): the payload of the
 * `BatchOp::Subscribe` variant (declaration id 68; `crates/query/
 * shamir-query-types/src/ops/subscribe/subscribe_op.rs`), pinned by the
 * converted oracle `converted/roots_side/write_ops/subscribe_op_tests.rs`
 * (`subscribe_op_exact_numeric_bytes_cover_defaults_and_holes` 53-143:
 * fixmap 0x83 with ids {0, 1, 2} and the 0x84 from_version frame; the
 * defaults decode / canonical re-encode at 145-174; the u64 width
 * boundaries at 184-224; the derived refusals at 235-261).
 *
 * Numeric wire rule — a member-id keyed map `0=subscribe, 1=deliver,
 * 2=initial, 3=from_version, 4=incarnations` (`deny_unknown_fields`;
 * `incarnations` is written only when true): `subscribe` (the
 * `Vec<SubscriptionSource>`), `deliver` (the `DeliverMode` adapter value)
 * and `initial` carry `default` with NO skip attribute — they are ALWAYS
 * written and decode an absent member through the default
 * (`deliver` `'records'`, `initial` false); `from_version` skips a `None`
 * and decodes an absent member as `null`. A missing `subscribe` member is
 * the `decode` class (no Rust default exists).
 *
 * Named-form TS value: `{ subscribe, deliver, initial, from_version }`, plus
 * `incarnations: true` when set.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { normalizeInt } from '../../../root/common.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

const U64_MAX = 0xffff_ffff_ffff_ffffn;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `SubscribeOp: ${message}`);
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

export const SUBSCRIBE_OP_ADAPTER: WireDictAdapter = {
  typeName: 'SubscribeOp',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('SubscribeOp member id');
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= 5) {
        throw decodeError(`denies the unknown member index ${String(id)}`);
      }
      if (seen.has(id)) throw decodeError(`duplicate member index ${id}`);
      seen.add(id);
      switch (id) {
        case 0: {
          const sources = reader.readArrayHeader();
          const items: unknown[] = [];
          for (let i = 0; i < sources; i += 1) {
            items.push(sliceCodec().read(reader, 'SubscriptionSource', budget));
          }
          values.set(id, items);
          break;
        }
        case 1:
          values.set(id, sliceCodec().read(reader, 'DeliverMode', budget));
          break;
        case 2:
        case 4:
          values.set(id, reader.readBool());
          break;
        default:
          if (reader.peekByte() === 0xc0) {
            reader.readNil();
            values.set(id, null);
          } else {
            const version = reader.readU64();
            if (version < 0n || version > U64_MAX) throw decodeError(`from_version ${version} out of range for u64`);
            values.set(id, normalizeInt(version));
          }
          break;
      }
    }
    if (!seen.has(0)) {
      // serde `missing_field` on `subscribe` — no Rust default exists.
      throw decodeError('missing required member (subscribe)');
    }
    return {
      subscribe: values.get(0),
      deliver: values.get(1) ?? 'records',
      initial: values.get(2) ?? false,
      from_version: values.get(3) ?? null,
      ...(values.get(4) === true ? { incarnations: true } : {}),
    };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('SubscribeOp requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'subscribe' && key !== 'deliver' && key !== 'initial' && key !== 'from_version' && key !== 'incarnations') {
        throw new TypeError(`SubscribeOp named-form value has undeclared field "${key}"`);
      }
    }
    const sources = record['subscribe'];
    if (!Array.isArray(sources)) throw new TypeError('SubscribeOp named-form value requires a "subscribe" array');
    const entries: { index: number; write: () => void }[] = [
      {
        index: 0,
        write: () => {
          writer.writeArrayHeader(sources.length);
          for (const item of sources) {
            sliceCodec().write(writer, 'SubscriptionSource', item, budget);
          }
        },
      },
      { index: 1, write: () => sliceCodec().write(writer, 'DeliverMode', record['deliver'] ?? 'records', budget) },
      { index: 2, write: () => writer.writeBool(record['initial'] === true) },
    ];
    if (!isNone(record['from_version'])) {
      if (typeof record['from_version'] !== 'number' && typeof record['from_version'] !== 'bigint') {
        throw new TypeError('SubscribeOp from_version requires a number or bigint or null');
      }
      entries.push({ index: 3, write: () => writer.writeUnsigned(record['from_version'] as number | bigint) });
    }
    if (record['incarnations'] === true) entries.push({ index: 4, write: () => writer.writeBool(true) });
    writer.writeMapHeader(entries.length);
    for (const { index, write } of entries) {
      writer.writeUnsigned(index);
      write();
    }
  },
};
