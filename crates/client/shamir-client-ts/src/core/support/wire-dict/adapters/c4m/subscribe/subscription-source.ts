/**
 * The `SubscriptionSource` adapter (round C4m): one source of
 * `SubscribeOp.subscribe` (`crates/query/shamir-query-types/src/
 * ops/subscribe/source.rs` 74-120, a CUSTOM serde impl — the generic
 * generated-table writer cannot reproduce its byte order or holes).
 *
 * Numeric wire rule — a member-id keyed map written in the CUSTOM order
 * `0=table, 2=events, 4=filter` (filter ONLY when `Some` — the None hole
 * is never emitted). Reserved member ids 1 and 3 are refused on decode
 * (`SourceMemberId`, source.rs 40-71); any other unknown id is skipped
 * permissively (the decoder ignores unrecognized members). A missing
 * member 0 (table) or 2 (events) is the `decode` class.
 *
 * Named-form TS value: `{ table, events, filter }` where `filter` is the
 * `Filter` slice value or `null`.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `SubscriptionSource: ${message}`);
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

export const SUBSCRIPTION_SOURCE_ADAPTER: WireDictAdapter = {
  typeName: 'SubscriptionSource',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    let table: unknown;
    let events: unknown;
    let filter: unknown;
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('SubscriptionSource member id');
      if (id === 1 || id === 3) {
        throw decodeError(`reserved member id ${id} is forbidden`);
      }
      if (id === 0) {
        if (table !== undefined) throw decodeError('duplicate member id 0 (table)');
        table = sliceCodec().read(reader, 'TableRef', budget);
      } else if (id === 2) {
        if (events !== undefined) throw decodeError('duplicate member id 2 (events)');
        events = sliceCodec().read(reader, 'EventMask', budget);
      } else if (id === 4) {
        if (filter !== undefined) throw decodeError('duplicate member id 4 (filter)');
        filter = sliceCodec().read(reader, 'Filter', budget);
      } else {
        reader.skipValue(4, 'SubscriptionSource member');
      }
    }
    if (table === undefined || events === undefined) {
      throw decodeError('missing required member (table / events)');
    }
    return { table, events, filter: filter ?? null };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('SubscriptionSource requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (key !== 'table' && key !== 'events' && key !== 'filter') {
        throw new TypeError(`SubscriptionSource named-form value has undeclared field "${key}"`);
      }
    }
    if (record['table'] === undefined) throw new TypeError('SubscriptionSource named-form value requires "table"');
    if (record['events'] === undefined) throw new TypeError('SubscriptionSource named-form value requires "events"');
    writer.writeMapHeader(record['filter'] === null || record['filter'] === undefined ? 2 : 3);
    writer.writeUnsigned(0);
    sliceCodec().write(writer, 'TableRef', record['table'], budget);
    writer.writeUnsigned(2);
    sliceCodec().write(writer, 'EventMask', record['events'], budget);
    if (record['filter'] !== null && record['filter'] !== undefined) {
      writer.writeUnsigned(4);
      sliceCodec().write(writer, 'Filter', record['filter'], budget);
    }
  },
};
