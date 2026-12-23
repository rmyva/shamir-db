/**
 * The `InsertedRecord` adapter (round C4j): the hand-written write-result
 * record terminal (`src/ops/write/inserted_record.rs`).
 *
 * Wire rule: both `Serialize` and `Deserialize` of `InsertedRecord` always
 * return `Err(custom("InsertedRecord requires numeric wire encoding"))`.
 * The numeric wire therefore has NO
 * `InsertedRecord` form: every read and write is the `decode` class
 * (`wire/codec/entry.rs` maps the serde custom error to `Decode`). The
 * shared JSON vectors `insertedrecord-map` / `insertedrecord-scalar` pin
 * the refusal in both directions.
 */

import type { StrictReader, WireValue } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';
import { WireStrictError } from '../../../primitives/errors.js';

export const INSERTED_RECORD_ADAPTER: WireDictAdapter = {
  typeName: 'InsertedRecord',

  read(_reader: StrictReader, budget: number): WireValue {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'InsertedRecord: nested slice depth budget exceeded');
    }
    throw new WireStrictError('decode', 'InsertedRecord requires numeric wire encoding');
  },

  write(_writer: WireWriter, _value: unknown, budget: number): void {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'InsertedRecord: nested slice depth budget exceeded');
    }
    throw new WireStrictError('decode', 'InsertedRecord requires numeric wire encoding');
  },
};
