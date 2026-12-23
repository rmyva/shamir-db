/**
 * The `QueryValue` adapter (round C4j): the hand-written `Value<String>`
 * data terminal (type alias `QueryValue`, shamir-types
 * `src/types/value.rs`), whose serde impl is fully self-describing —
 * `serialize` (lines 60-95) writes raw scalars, sequences and maps (no
 * variant key anywhere) and `deserialize` (lines 363-370) runs
 * `deserialize_any`. Exact golden slots:
 * - `execute_oracle_tests.rs` line 511: `Null` = `0xc0`;
 * - `inserted_record_tests.rs` line 45: `Int(1)` = `0x01`, lines 28/54:
 *   string-keyed maps with `$` keys verbatim;
 * - `set_op_tests.rs` SET_PLAIN (lines 17-19): `{"qty": 1}` =
 *   `81 a3 "qty" 01` and the scalar key `a1 "k"`.
 *
 * Wire rule (value.rs 60-95 + the visitor 165-318):
 * - `Null` → nil; `Bool` → bool; `Int(i64)` → the rmp shortest signed
 *   form; `F64` → float64 `cb`; `Dec`/`Big`/`Str` → a STRING (the decimal
 *   text for Dec/Big); `Bin` → bin; `List`/`Set` → array; `Map` → map.
 * - decode: a raw `uint64` above `i64::MAX` promotes to `Big`
 *   (`visit_u64`, value.rs 186-195), whose encode is its DECIMAL STRING.
 * - rejects (all the `decode` class: serde `invalid_type`, unmapped by
 *   `entry.rs`): a msgpack ext value (no `visit_ext`), an integer/other
 *   non-string MAP KEY, and a bin key whose bytes are NOT valid UTF-8.
 * - decoder parity (round C4j2, D1: accept exactly what the Rust decoder
 *   accepts, pinned by `query_value_parity_tests.rs`): an `f32` marker is
 *   accepted and widened to the `F64` named form (`visit_f32` is not
 *   overridden, serde forwards to `visit_f64`), and a `bin` map KEY whose
 *   bytes are valid UTF-8 is accepted as the string key (serde's string
 *   visitor accepts `visit_bytes` on valid UTF-8). Both forms are
 *   NON-CANONICAL (the Rust encoder never emits them), so they never
 *   re-encode to their input bytes and stay out of `numeric_vectors.json`.
 *
 * D2 (round C4j2): operand markers (`$query`, `$fn`, `$cond`, `$expr`, a
 * `$query` with `path`) in write slots are classified by the Rust PLANNER
 * after decoding (engine query crate `planner.rs` ~381-397 and ~469-535),
 * NOT by the wire codec: this adapter preserves those maps as `QueryValue`
 * data and never classifies them.
 *
 * Named-form TS value: the generic `WireValue` tree (null / boolean /
 * number / bigint / string / Uint8Array / arrays / boxed `{ f64 }`),
 * with maps as `{ entries }` in INSERTION order — `TMap` is an IndexMap
 * (shamir-collections lib.rs line 72), so encode preserves wire order; the
 * decode REFUSES a duplicate map key with the typed decode error (master
 * `insert_strict`, value.rs ~292-315: persisted and untrusted bytes are
 * strict, a duplicate member never silently collapses or overrides).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import type { StrictReader, WireValue } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';

const I64_MAX = 9223372036854775807n;

/**
 * UTF-8 decoder with fatal errors, BOM-preserving (D1: invalid UTF-8 in a
 * bin key is rejected). `ignoreBOM: true` matches `StrictReader.readStr`
 * (reader.ts 486): a leading U+FEFF is member text, never stripped.
 */
const UTF8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `QueryValue: ${message}`);
}

/** One normalized QueryValue map entry. */
export interface QueryValueMapEntry {
  readonly key: string;
  value: WireValue;
}

/**
 * A pre-encoded WRITE-OPERAND extension (`ops/write/operand.rs`, numeric
 * wire mode): the Rust encoder writes a `QueryValue` map that carries an
 * executable `$`-marker (`$fn`/`$param`/`$query`/`$cond`/`$expr`) as a
 * MessagePack `ext` value of type 1 whose payload is the NUMERIC
 * `FilterValue` frame, and its decoder refuses the plain map form
 * ("numeric executable slot contains an unencoded operand map"). Only the
 * four operand slots (`InsertOp.values`, `UpdateOp.set`, `SetOp.key`,
 * `SetOp.value`) admit it, so only the numeric dial bridge
 * (`adapters/impl/c4d/bridge/lower-value.ts`) produces one. The DECODE side
 * never yields this type: a `QueryValue` visitor has no `visit_ext`, so an
 * incoming ext stays the `decode` refusal below.
 */
export class OperandExt {
  readonly data: Uint8Array;

  constructor(data: Uint8Array) {
    this.data = data;
  }
}

/** True when the value is a normalized QueryValue map tree. */
export function isQueryValueMap(value: unknown): value is { readonly entries: readonly QueryValueMapEntry[] } {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    && Array.isArray((value as { entries?: unknown }).entries);
}

function isMapMarkerByte(marker: number): boolean {
  return (marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf;
}

function isArrayMarkerByte(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

/** Decode one QueryValue scalar (a non-container marker). */
function readScalar(reader: StrictReader): WireValue {
  const value = reader.readValue();
  if (typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array)) {
    if ('extType' in value) {
      throw decodeError('a msgpack ext value is not a QueryValue');
    }
    if ('f32' in value) {
      // D1 decoder parity (`query_value_parity_tests.rs`
      // `query_value_decodes_f32_marker_as_f64`): serde's default forwards
      // the f32 marker to `visit_f64`; the value decodes as `F64` (the boxed
      // `{ f64 }` named form). The encoder below never emits f32.
      return { f64: value.f32 };
    }
  }
  if (typeof value === 'bigint' && value > I64_MAX) {
    // visit_u64 promotion (value.rs lines 186-195): above i64::MAX the
    // value becomes Big, whose encode is the DECIMAL STRING.
    return value.toString();
  }
  return value;
}

/** Decode one whole QueryValue tree under the remaining `depth` budget. */
export function readQueryValueTree(reader: StrictReader, depth: number): WireValue {
  const marker = reader.peekByte();
  if (marker === undefined) {
    throw decodeError('MessagePack input ended early');
  }
  if (isMapMarkerByte(marker)) {
    if (depth <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    const count = reader.readMapHeader();
    const positions = new Map<string, number>();
    const entries: QueryValueMapEntry[] = [];
    for (let i = 0; i < count; i += 1) {
      const keyMarker = reader.peekByte();
      if (keyMarker === undefined) {
        throw decodeError('MessagePack input ended early');
      }
      // D1 decoder parity (`query_value_parity_tests.rs`
      // `query_value_accepts_bin_marker_as_map_key`): a bin map KEY whose
      // bytes are valid UTF-8 becomes the plain string key (serde's string
      // visitor accepts `visit_bytes` on valid UTF-8); invalid UTF-8 in such
      // a key is REJECTED. A leading U+FEFF is preserved (`ignoreBOM:
      // true`, the same rule as `StrictReader.readStr`, reader.ts 486). The
      // Rust encoder never emits a bin key, so the form is decode-only and
      // non-canonical.
      if (keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6) {
        const bin = reader.readBin();
        let text: string;
        try {
          text = UTF8.decode(bin);
        } catch {
          throw decodeError('invalid UTF-8 in a bin map key is not a QueryValue map key');
        }
        const value = readQueryValueTree(reader, depth - 1);
        const existing = positions.get(text);
        if (existing !== undefined) {
          throw decodeError(`duplicate map key: "${text}"`);
        }
        positions.set(text, entries.length);
        entries.push({ key: text, value });
        continue;
      }
      const key = reader.readKey();
      if (typeof key !== 'string') {
        throw decodeError('an integer map key is not a QueryValue map key');
      }
      const value = readQueryValueTree(reader, depth - 1);
      // insert_strict (master value.rs ~292-315): a repeated key is a typed
      // decode refusal, never a collapse or override.
      const existing = positions.get(key);
      if (existing !== undefined) {
        throw decodeError(`duplicate map key: "${key}"`);
      }
      positions.set(key, entries.length);
      entries.push({ key, value });
    }
    return { entries };
  }
  if (isArrayMarkerByte(marker)) {
    if (depth <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    const count = reader.readArrayHeader();
    const items: WireValue[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(readQueryValueTree(reader, depth - 1));
    }
    return items;
  }
  return readScalar(reader);
}

/** Encode one QueryValue tree under the remaining `depth` budget. */
export function writeQueryValueTree(writer: WireWriter, value: unknown, depth: number): void {
  if (isQueryValueMap(value)) {
    if (depth <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    for (const entry of value.entries) {
      if (typeof entry.key !== 'string') {
        throw new TypeError('QueryValue map keys must be strings');
      }
    }
    writer.writeMapHeader(value.entries.length);
    for (const entry of value.entries) {
      writer.writeStr(entry.key);
      writeQueryValueTree(writer, entry.value, depth - 1);
    }
    return;
  }
  if (Array.isArray(value)) {
    if (depth <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    writer.writeArrayHeader(value.length);
    for (const item of value) {
      writeQueryValueTree(writer, item, depth - 1);
    }
    return;
  }
  if (value instanceof Uint8Array) {
    // `Bin(Vec<u8>)`: serialize_bytes (value.rs 68-73, `visit_bytes`
    // 201-216); writer.ts 440-447 writes the canonical bin form.
    writer.writeValue(value);
    return;
  }
  if (value instanceof OperandExt) {
    // The write-operand extension (`ops/write/operand.rs`): ext type 1 over
    // the NUMERIC `FilterValue` frame of the operand. Produced by the numeric
    // dial bridge for the four write slots only.
    writer.writeExt(1, value.data);
    return;
  }
  if (typeof value === 'object' && value !== null) {
    if ('f64' in value) {
      // `F64(f64)`: serialized as a raw f64 (value.rs 68-73, `visit_f64`
      // 201-216); the boxed `WireF64` form survives the 0xcb marker.
      writer.writeValue(value as { readonly f64: number });
      return;
    }
    // A boxed ext value has no QueryValue named form (a float32 value is
    // accepted on decode, widened to the `{ f64 }` named form, so the only
    // way `{ f64 }` appears is post-decode; the canonical writer below then
    // emits `cb`).
    throw new TypeError('QueryValue requires a scalar, array or { entries } map tree');
  }
  if (typeof value === 'bigint' && value > I64_MAX) {
    throw new TypeError('QueryValue Int carries at most i64::MAX');
  }
  // writeValue covers null / boolean / number / bigint / string /
  // Uint8Array with exactly the rmp canonical forms of value.rs 60-95.
  writer.writeValue(value as Parameters<WireWriter['writeValue']>[0]);
}

export const QUERY_VALUE_ADAPTER: WireDictAdapter = {
  typeName: 'QueryValue',

  read(reader, budget) {
    if (budget <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    return readQueryValueTree(reader, budget);
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    writeQueryValueTree(writer, value, budget);
  },
};
