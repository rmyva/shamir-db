/**
 * The `FilterValue` adapter (round C4e item 2): the mode-aware hand-written
 * serde of `crates/query/shamir-query-types/src/read/filter_value.rs` (the
 * `wire` module lines 141-208 and `read/filter_value_decoder.rs` lines
 * 144-497), pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * read_side/filter/filter_value_tests.rs` (exact golden literals for all 13
 * FIXED ids at lines 6-40, asserted at 103-123; the `Binary` bin rule at
 * lines 125-133: a bin payload is the accepted form and a msgpack ARRAY of
 * integers at id 4 is the `decode` class) and the shared typed-error
 * contract (lines 135-139).
 *
 * Wire rule (both directions), per the NUMERIC wire (`filter_value.rs` wire
 * module + `filter_value_decoder.rs` wire visitor, oracle
 * `read/filter/tests/filter_value_tests.rs`):
 * - the enum site is the EXTERNAL grammar (`readExternalEnum` of
 *   `primitives/reader.ts`, non-plain): the unit variant `Null` is the bare
 *   id `00` and also `{0: nil}`; a BARE id `1..=16` of a payload variant is
 *   `invalid-shape` and a bare id `> 16` is `invalid-identifier`; a map key
 *   id `0` is `invalid-shape`; a second map entry is `multiple-entries`;
 * - id 4 `Binary` is the serde_bytes BIN form: any bin marker is accepted,
 *   an array of integers is `decode`;
 * - ids 7-16 wrap their member in the STRICT `Single<T>` indexed map
 *   (decoder lines 236-262): member id 0 ONLY — an unknown member id is
 *   `invalid-identifier`, a repeated id 0 is `decode` and a missing id 0
 *   too;
 * - id 7 `FieldRef` payload is `{0: FieldTarget}`: a NONEMPTY array of
 *   NONZERO u64 field ids (Source), `{0: slot}` (projected output) or
 *   `{1: nil}` (record identity) (`read/core/field_path.rs`);
 * - id 8 `QueryRef` payload is the bare `RefStep` struct map
 *   `{0: op u64, 1: [NavStep...]}` — steps are required (may be empty),
 *   every reference index is UNSIGNED (`{1: U}`), a signed index or the
 *   other NavStep forms are refused (`read/core/query_ref.rs`);
 * - id 12 `Param` payload is `{0: BindingSlot}` (u64), id 13 `LiteralKey`
 *   `{0: FieldId}` (NONZERO u64), id 16 `Reactive` `{0: U in 0..=3}`
 *   (0 table / 1 op / 2 key / 3 commit_version; anything else is
 *   `invalid-identifier`);
 * - id 14 `Navigation` payload is `{0: [Row10NavStep...]}`: each step is a
 *   ONE-ENTRY map `{0: F}` or `{1: i64}` (negative counts from the end;
 *   unsigned above i64::MAX is `invalid-identifier`); the empty list is
 *   the identity navigation;
 * - id 15 `LiteralDocument` payload is `{0: DVal}`: plain scalars, arrays
 *   and maps keyed by the canonical `K(F)` field-key BIN; executable or
 *   reflective EXT nodes are refused (`validate_literal_document`);
 * - id 2 `Int` is i64 (an unsigned payload beyond i64::MAX is `decode`) and
 *   id 3 `Float` the float64 marker;
 * - the recursion companions `FnCall` (id 9 member), `FilterExpr` (id 10
 *   member) and `Cond` (id 11 member, `Box` transparent) are implemented
 *   here with their own exact rules (see `readFnCall`/`readFilterExpr`/
 *   `readCond`); every recursive descent consumes ONE slice-depth level.
 *
 * Named-form TS value (discriminated object):
 * `{ variant: 'Null' }`, `{ variant: 'Bool', value }`,
 * `{ variant: 'Int', value }`, `{ variant: 'Float', value }`,
 * `{ variant: 'Binary', value: Uint8Array }`,
 * `{ variant: 'String', value }`, `{ variant: 'Array', value: FV[] }`,
 * `{ variant: 'FieldRef', path: FieldTarget }` where `FieldTarget` is a
 * NONEMPTY array of NONZERO unsigned field ids (Source), `{ output: U }`
 * (projected output column) or `{ identity: true }` (record identity),
 * `{ variant: 'QueryRef', op: U, steps: NavStep[] }`,
 * `{ variant: 'FnCall', call: FnCallNamed }`,
 * `{ variant: 'Expr', expr: { op, args } }`,
 * `{ variant: 'Cond', cond: { if, then, else } }`,
 * `{ variant: 'Param', slot: U }`,
 * `{ variant: 'LiteralKey', key: F }` (nonzero u64),
 * `{ variant: 'Navigation', steps: NavStep[] }` (row-10 subset),
 * `{ variant: 'LiteralDocument', value: DVal }`,
 * `{ variant: 'Reactive', field: 0 | 1 | 2 | 3 }` — where a `NavStep` named
 * form is `{ field: F }`, `{ index: U }`, `{ indexFromEnd: i64 }`,
 * `'all'`, `'count'`, `{ projectedColumn: U }`, `'identity'` or
 * `{ nestedResult: O }`, and the `DVal` named form is the plain scalar tree
 * (null / bool / number / bigint / string / Uint8Array / arrays) with
 * object maps as `{ entries: [{ key: F, value: DVal }...] }` in insertion
 * order. `FnCallNamed` is the bare function name string (`Simple`) or
 * `{ variant: 'Complex', name, args }`.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, type StrictReader, readExternalEnum, type ExternalEnumVariant } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { normalizeInt } from '../../../root/common.js';
import { sliceCodec } from '../../slice-codec.js';
import { readDVal, writeDVal } from './dval.js';
import { validatedFnCall } from './fn-call-arguments.js';
import type { WireDictAdapter } from '../../adapter.js';
/** The i64 bounds of the `Int` payload (an out-of-range unsigned is `decode`). */
const I64_MIN = -0x8000_0000_0000_0000n;
const I64_MAX = 0x7fff_ffff_ffff_ffffn;

type FnCallNamed = string | Record<string, unknown>;

function decodeError(message: string): never {
  throw new WireStrictError('decode', message);
}

function shapeError(message: string): never {
  throw new WireStrictError('invalid-shape', message);
}

function identifierError(message: string): never {
  throw new WireStrictError('invalid-identifier', message);
}

function positionalStruct(): never {
  throw new WireStrictError('positional-struct', 'wire structs must use maps, not positional arrays');
}
/** A scalar where the keyed payload struct is expected is `decode` (payload.ts parity). */
function readStructHeaderOrDecode(reader: StrictReader, what: string): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', `${what}: wire struct must be a keyed map, not a scalar`);
    }
    throw error;
  }
}
/**
 * A scalar where the keyed payload struct is expected is `decode`
 * (`WireVisitor` forwards `deserialize_struct` on a scalar to `visit_...`
 * invalid-shape, which serde maps to the `decode` class — payload.ts parity).
 * The positional-array class is preserved by the callers' earlier explicit
 * array checks; this helper only rewrites the scalar/map-header case.
 */
function readMapHeaderOrDecode(reader: StrictReader, what: string): number {
  try {
    return reader.readMapHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', `${what}: wire struct must be a keyed map, not a scalar`);
    }
    throw error;
  }
}
/** True for a fixarray/array16/32 marker byte. */
function isArrayMarker(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

/** True for a fixmap/map16/32 marker byte. */
function isMapMarker(marker: number): boolean {
  return (marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf;
}

/**
 * One `Single<T>` payload map (decoder lines 223-262): member id 0 is read
 * with `readMember`, unknown ids are skipped (fully parsed, `IgnoredAny`),
 * a repeated id 0 and a missing id 0 are `decode`, a positional array at
 * the site is `positional-struct`, a scalar is `decode`.
 */
function readSingleMap(reader: StrictReader, what: string, readMember: () => unknown): unknown {
  const marker = reader.peekByte();
  if (marker === undefined) {
    decodeError('FilterValue: MessagePack input ended early');
  }
  if (isArrayMarker(marker)) {
    reader.readArrayHeader();
    positionalStruct();
  }
  if (!isMapMarker(marker)) {
    // A scalar where the payload map is expected: fully parsed, then `decode`.
    reader.skipValue(MAX_SKIP_DEPTH, what);
    decodeError('FilterValue payload must be an indexed map');
  }
  const count = reader.readMapHeader();
  let value: unknown;
  let seen = false;
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    if (typeof key === 'bigint' || key < 0) {
      identifierError('FilterValue payload keys must be unsigned member ids');
    }
    if (key === 0) {
      if (seen) {
        decodeError('FilterValue payload repeats member id 0');
      }
      seen = true;
      value = readMember();
    } else {
      // Strict `Single<T>`: an unknown member id is `invalid-identifier`
      // (decoder line 250), NOT a skipped extension.
      identifierError(`FilterValue payload has no member id ${key}`);
    }
  }
  if (!seen) {
    decodeError('FilterValue payload is missing member id 0');
  }
  return value;
}

/** Decode one NONZERO unsigned field id (`FieldId`, field_path.rs 43-80). */
function readFieldId(reader: StrictReader, what: string): bigint {
  const id = reader.readU64();
  if (id === 0n) decodeError(`${what}: field id 0 is not a published field`);
  return id;
}

/**
 * The `FieldTarget` payload of `FieldRef` (field_path.rs TargetVisitor):
 * a NONEMPTY array of NONZERO u64 field ids (Source), a one-entry map
 * `{0: slot}` (projected output) or `{1: nil}` (record identity); every
 * other shape is the `decode` class.
 */
function readFieldTarget(reader: StrictReader, what: string): unknown {
  const marker = reader.peekByte();
  if (marker !== undefined && (marker >= 0x80 && marker <= 0x8f || marker === 0xde || marker === 0xdf)) {
    const count = reader.readStructHeader();
    if (count !== 1) decodeError(`${what}: field target map must have exactly one entry`);
    const key = reader.readU64();
    if (key === 0n) return { output: reader.readU64() };
    if (key === 1n) {
      if (reader.peekByte() !== 0xc0) decodeError(`${what}: record identity payload must be nil`);
      reader.readNil();
      return { identity: true };
    }
    decodeError(`${what}: unknown field target identifier ${key}`);
  }
  const count = reader.readArrayHeader();
  const segments: bigint[] = [];
  for (let i = 0; i < count; i += 1) {
    segments.push(readFieldId(reader, what));
  }
  if (segments.length === 0) decodeError(`${what}: field path must not be empty`);
  return segments;
}

/** One strict row-10 navigation step: the ONE-ENTRY map `{0: F}` / `{1: i64}`. */
function readRow10NavStep(reader: StrictReader, what: string): unknown {
  const marker = reader.peekByte();
  if (marker === undefined || !(marker >= 0x80 && marker <= 0x8f || marker === 0xde || marker === 0xdf)) {
    reader.skipValue(MAX_SKIP_DEPTH, what);
    decodeError(`${what}: navigation step must be a one-entry numeric map`);
  }
  const count = reader.readMapHeader();
  if (count === 0) decodeError(`${what}: navigation step map must have exactly one entry`);
  const tag = reader.readU64();
  let step: unknown;
  if (tag === 0n) {
    step = { field: readFieldId(reader, what) };
  } else if (tag === 1n) {
    // RowIndex: the signed i64 marker; a positive value above i64::MAX is
    // `invalid-identifier` (navigation_step.rs Row10NavStepDe).
    const value = reader.readI64();
    if (value > I64_MAX) identifierError(`${what}: navigation index exceeds the signed range`);
    step = value < 0n ? { indexFromEnd: value } : { index: value };
  } else {
    identifierError(`${what}: navigation step tag ${tag} is not 0 or 1`);
  }
  if (count > 1) {
    reader.skipValue(MAX_SKIP_DEPTH, what);
    throw new WireStrictError('multiple-entries', `${what}: navigation step map must have exactly one entry`);
  }
  return step;
}

/**
 * The strict `NavStep` of a QUERY REFERENCE (`query_ref.rs` StrictRefSteps
 * via NavStepVisitor): a bare id `2`/`3`/`5` (all/count/identity), a
 * one-entry map `{0: F}` / `{1: U}` / `{4: slot}` / `{6: op}`; a SIGNED
 * `{1: i64}` marker is refused in the reference context.
 */
function readRefNavStep(reader: StrictReader, what: string): unknown {
  const marker = reader.peekByte();
  if (marker !== undefined && marker >= 0 && marker <= 0x7f || marker === 0xcc || marker === 0xcd || marker === 0xce || marker === 0xcf) {
    const bare = reader.readU64();
    if (bare === 2n) return 'all';
    if (bare === 3n) return 'count';
    if (bare === 5n) return 'identity';
    identifierError(`${what}: navigation id ${bare} owns no step variant`);
  }
  if (marker === undefined || !(marker >= 0x80 && marker <= 0x8f || marker === 0xde || marker === 0xdf)) {
    reader.skipValue(MAX_SKIP_DEPTH, what);
    decodeError(`${what}: navigation step must be a bare id or a one-entry tagged map`);
  }
  const count = reader.readMapHeader();
  if (count === 0) decodeError(`${what}: navigation step map must have exactly one entry`);
  const tag = reader.readU64();
  let step: unknown;
  if (tag === 0n) {
    step = { field: readFieldId(reader, what) };
  } else if (tag === 1n) {
    const m = reader.peekByte();
    step = { index: m !== undefined && (m <= 0x7f || m === 0xcc || m === 0xcd || m === 0xce || m === 0xcf) ? reader.readU64() : (reader.readIdentifier(what) as never) };
  } else if (tag === 4n) {
    step = { projectedColumn: reader.readU64() };
  } else if (tag === 6n) {
    step = { nestedResult: reader.readU64() };
  } else {
    identifierError(`${what}: navigation tag ${tag} owns no step variant`);
  }
  if (count > 1) {
    reader.skipValue(MAX_SKIP_DEPTH, what);
    throw new WireStrictError('multiple-entries', `${what}: navigation step map must have exactly one entry`);
  }
  return step;
}

/** The `RefStep` payload of `QueryRef`: `{0: op u64, 1: [NavStep...]}`. */
function readRefStep(reader: StrictReader, what: string): unknown {
  const count = reader.readMapHeader();
  let op: bigint | undefined;
  let steps: unknown[] | undefined;
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    if (typeof key === 'bigint' || key < 0) {
      identifierError(`${what} keys must be unsigned member ids`);
    }
    if (key === 0) {
      if (op !== undefined) decodeError(`${what}: duplicate query-reference field 0`);
      const m = reader.peekByte();
      op = m !== undefined && (m <= 0x7f || m === 0xcc || m === 0xcd || m === 0xce || m === 0xcf) ? reader.readU64() : (reader.readIdentifier(what) as never);
    } else if (key === 1) {
      if (steps !== undefined) decodeError(`${what}: duplicate query-reference field 1`);
      const length = reader.readArrayHeader();
      steps = [];
      for (let e = 0; e < length; e += 1) steps.push(readRefNavStep(reader, what));
    } else {
      decodeError(`${what}: unknown query-reference field ${key}`);
    }
  }
  if (op === undefined) decodeError(`${what}: missing query-reference field 0 (op)`);
  if (steps === undefined) decodeError(`${what}: missing query-reference field 1 (steps)`);
  return { op, steps };
}

/** True for a fixmap/map16/32 marker byte (local narrow re-check). */
function isMapMarkerByte(marker: number | undefined): boolean {
  return marker !== undefined && (marker >= 0x80 && marker <= 0x8f || marker === 0xde || marker === 0xdf);
}

/** The `FnCall` grammar (fn_call_tests.rs lines 24-27, 40-66): id-dispatched. */
export function readFnCall(reader: StrictReader, budget: number, what: string): FnCallNamed {
  const variants: ExternalEnumVariant<unknown>[] = [
    {
      id: 0,
      unit: false,
      readPayload: (payloadReader) => payloadReader.readStr(),
    },
    {
      id: 1,
      unit: false,
      readPayload: (payloadReader) => {
        // `Complex { name, args }`: name id 0 required, args id 1 default
        // `[]` + `skip_serializing_if = Vec::is_empty` (fn_call.rs lines
        // 29-33); unknown ids ignored, duplicates `decode`.
        const marker = payloadReader.peekByte();
        if (marker !== undefined && isArrayMarker(marker)) {
          payloadReader.readArrayHeader();
          positionalStruct();
        }
        const count = readMapHeaderOrDecode(payloadReader, 'FnCall.Complex');
        let name: string | undefined;
        let args: unknown[] | undefined;
        for (let i = 0; i < count; i += 1) {
          const key = payloadReader.readIdentifier(what);
          if (typeof key === 'bigint' || key < 0) {
            identifierError('FnCall payload keys must be unsigned member ids');
          }
          if (key === 0) {
            if (name !== undefined) decodeError('FnCall payload repeats member id 0');
            name = payloadReader.readStr();
          } else if (key === 1) {
            if (args !== undefined) decodeError('FnCall payload repeats member id 1');
            const elementCount = payloadReader.readArrayHeader();
            args = [];
            for (let e = 0; e < elementCount; e += 1) {
              args.push(readFilterValueInto(payloadReader, budget - 1));
            }
          } else {
            payloadReader.skipValue(MAX_SKIP_DEPTH, what);
          }
        }
        if (name === undefined) {
          decodeError('FnCall payload is missing member id 0 (name)');
        }
        return { variant: 'Complex', name, args: args ?? [] };
      },
    },
  ];
  return validatedFnCall(readExternalEnum(reader, variants, what).value as FnCallNamed);
}

/** The `FilterExpr` grammar (`82 00 <op id> 01 <args array>`, oracle line 65). */
export function readFilterExpr(reader: StrictReader, budget: number, what: string): Record<string, unknown> {
  const codec = sliceCodec();
  const count = readStructHeaderOrDecode(reader, what);
  let op: unknown;
  let args: unknown;
  let seenOp = false;
  let seenArgs = false;
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    if (typeof key === 'bigint' || key < 0) {
      identifierError('FilterExpr keys must be unsigned member ids');
    }
    if (key === 0) {
      if (seenOp) decodeError('FilterExpr repeats member id 0');
      seenOp = true;
      // The `FilterExprOp` unit enum: the bare declaration index.
      op = codec.read(reader, 'FilterExprOp', budget - 1);
    } else if (key === 1) {
      if (seenArgs) decodeError('FilterExpr repeats member id 1');
      seenArgs = true;
      const elementCount = reader.readArrayHeader();
      const items: unknown[] = [];
      for (let e = 0; e < elementCount; e += 1) {
        items.push(readFilterValueInto(reader, budget - 1));
      }
      args = items;
    } else {
      reader.skipValue(MAX_SKIP_DEPTH, what);
    }
  }
  if (!seenOp || !seenArgs) {
    decodeError('FilterExpr is missing a required member');
  }
  return { op, args };
}

/** The `Cond` grammar (`83 00 <Filter> 01 <then> 02 <else>`, oracle line 84). */
export function readCond(reader: StrictReader, budget: number, what: string): Record<string, unknown> {
  const codec = sliceCodec();
  const count = readStructHeaderOrDecode(reader, what);
  const members = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    if (typeof key === 'bigint' || key < 0) {
      identifierError('Cond keys must be unsigned member ids');
    }
    if (members.has(key)) {
      decodeError(`Cond repeats member id ${key}`);
    }
    const codecType = key === 0 ? 'Filter' : 'FilterValue';
    if (key === 0 || key === 1 || key === 2) {
      members.set(key, codec.read(reader, codecType, budget - 1));
    } else {
      // Unknown member id under a PERMISSIVE derived struct: the value is
      // still fully parsed (`IgnoredAny`) and the decode succeeds.
      reader.skipValue(MAX_SKIP_DEPTH, what);
    }
  }
  for (const id of [0, 1, 2]) {
    if (!members.has(id)) {
      decodeError(`Cond is missing member id ${id}`);
    }
  }
  return { if: members.get(0), then: members.get(1), else: members.get(2) };
}

/** Decode one `FilterValue` frame from `reader` (the recursion entry). */
export function readFilterValueInto(reader: StrictReader, budget: number): unknown {
  return FILTER_VALUE_ADAPTER.read(reader, budget);
}

/**
 * The variant callback table of one decode invocation: a FACTORY over the
 * per-call `budget` so every recursion edge captures the budget of ITS OWN
 * invocation (a module-level table with a shared mutable budget would let a
 * nested frame overwrite the sibling frames' budget).
 */
function filterValueVariants(budget: number): readonly ExternalEnumVariant<unknown>[] {
  return [
    { id: 0, unit: true, refuseMapForm: true },
    { id: 1, unit: false, readPayload: (r) => ({ value: r.readBool() }) },
    {
      id: 2,
      unit: false,
      readPayload: (r) => {
        const value = r.readI64();
        if (value < I64_MIN || value > I64_MAX) {
          decodeError('FilterValue Int payload out of range for i64');
        }
        // The generic decoder's number-or-bigint semantics (`root/common.ts`
        // `normalizeInt`): a safe integer narrows to `number`, anything
        // beyond `Number.MAX_SAFE_INTEGER` stays a `bigint`.
        return { value: normalizeInt(value) };
      },
    },
    { id: 3, unit: false, readPayload: (r) => ({ value: r.readF64() }) },
    { id: 4, unit: false, readPayload: (r) => ({ value: r.readBin() }) },
    { id: 5, unit: false, readPayload: (r) => ({ value: r.readStr() }) },
    {
      id: 6,
      unit: false,
      readPayload: (r) => {
        const count = r.readArrayHeader();
        const items: unknown[] = [];
        for (let i = 0; i < count; i += 1) {
          items.push(readFilterValueInto(r, budget - 1));
        }
        return { value: items };
      },
    },
    {
      id: 7,
      unit: false,
      readPayload: (r) => ({ path: readSingleMap(r, 'FilterValue.FieldRef', () => readFieldTarget(r, 'FilterValue.FieldRef')) }),
    },
    {
      id: 8,
      unit: false,
      // The id-8 payload is the BARE RefStep map {0: op, 1: steps}.
      readPayload: (r) => readRefStep(r, 'FilterValue.QueryRef'),
    },
    {
      id: 9,
      unit: false,
      readPayload: (r) => ({ call: readSingleMap(r, 'FilterValue.FnCall', () => readFnCall(r, budget - 1, 'FilterValue.FnCall')) }),
    },
    {
      id: 10,
      unit: false,
      readPayload: (r) => ({ expr: readSingleMap(r, 'FilterValue.Expr', () => readFilterExpr(r, budget - 1, 'FilterValue.Expr')) }),
    },
    {
      id: 11,
      unit: false,
      readPayload: (r) => ({ cond: readSingleMap(r, 'FilterValue.Cond', () => readCond(r, budget - 1, 'FilterValue.Cond')) }),
    },
    {
      id: 12,
      unit: false,
      readPayload: (r) => ({ slot: readSingleMap(r, 'FilterValue.Param', () => r.readU64()) }),
    },
    {
      id: 13,
      unit: false,
      readPayload: (r) => ({ key: readSingleMap(r, 'FilterValue.LiteralKey', () => readFieldId(r, 'FilterValue.LiteralKey')) }),
    },
    {
      id: 14,
      unit: false,
      readPayload: (r) => {
        const steps = readSingleMap(r, 'FilterValue.Navigation', () => {
          const length = r.readArrayHeader();
          const items: unknown[] = [];
          for (let i = 0; i < length; i += 1) items.push(readRow10NavStep(r, 'FilterValue.Navigation'));
          return items;
        }) as unknown[];
        return { steps };
      },
    },
    {
      id: 15,
      unit: false,
      readPayload: (r) => ({ value: readSingleMap(r, 'FilterValue.LiteralDocument', () => readDVal(r, 'FilterValue.LiteralDocument')) }),
    },
    {
      id: 16,
      unit: false,
      readPayload: (r) => {
        const field = readSingleMap(r, 'FilterValue.Reactive', () => r.readU64()) as bigint;
        if (field > 3n) {
          identifierError(`FilterValue.Reactive: event field index ${field} is outside 0..=3`);
        }
        return { field: Number(field) };
      },
    },
  ];
}

// ── write side ───────────────────────────────────────────────────────────────

function writePayloadFrame(writer: WireWriter, id: number, writePayload: () => void): void {
  writer.writeMapHeader(1);
  writer.writeUnsigned(id);
  writePayload();
}

function requireObject(value: unknown): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('FilterValue requires a discriminated object with a string "variant"');
  }
  const record = value as Record<string, unknown>;
  if (typeof record['variant'] !== 'string') {
    throw new TypeError('FilterValue requires a discriminated object with a string "variant"');
  }
  return record;
}

function requireMember(record: Record<string, unknown>, key: string): unknown {
  const raw = record[key];
  if (raw === undefined) {
    throw new TypeError(`FilterValue variant requires the member "${key}"`);
  }
  return raw;
}

/** Write the `FnCall` named form (bare string or the Complex object). */
export function writeFnCall(writer: WireWriter, value: unknown, budget: number): void {
  const codec = sliceCodec();
  if (typeof value === 'string') {
    // `FnCall::Simple` = `81 00 <str>` (fn_call_tests.rs line 24).
    writePayloadFrame(writer, 0, () => writer.writeStr(value));
    return;
  }
  if (typeof value !== 'object' || value === null) {
    throw new TypeError('FnCall requires a function-name string or a Complex object');
  }
  const record = value as Record<string, unknown>;
  if (record['variant'] !== 'Complex') {
    throw new TypeError('FnCall object value must be the Complex form');
  }
  const name = requireMember(record, 'name');
  if (typeof name !== 'string') {
    throw new TypeError('FnCall Complex requires the string member "name"');
  }
  // Rust `Vec<FilterValue>` only defaults when the member is absent; an
  // explicit `null` (or any non-array) is a type error, not an empty vec.
  const args = record['args'] === undefined ? [] : record['args'];
  if (!Array.isArray(args)) {
    // Fail closed: a non-array `args` must NOT be silently treated as the
    // skipped empty form (`fn_call.rs` lines 29-33 only skip an EMPTY vec).
    throw new TypeError('FnCall Complex requires the array member "args"');
  }
  writePayloadFrame(writer, 1, () => {
    if (args.length > 0) {
      writer.writeMapHeader(2);
      writer.writeUnsigned(0);
      writer.writeStr(name);
      writer.writeUnsigned(1);
      writer.writeArrayHeader(args.length);
      for (const item of args) {
        codec.write(writer, 'FilterValue', item, budget - 1);
      }
    } else {
      // `args` is skipped when empty (fn_call_tests.rs lines 25-27).
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      writer.writeStr(name);
    }
  });
}

/** Write the BARE `FilterExpr` struct map `{ op, args }` (args always written). */
export function writeFilterExpr(writer: WireWriter, value: unknown, budget: number): void {
  const codec = sliceCodec();
  if (typeof value !== 'object' || value === null) {
    throw new TypeError('FilterExpr requires an object with "op" and "args"');
  }
  const record = value as Record<string, unknown>;
  const op = requireMember(record, 'op');
  if (typeof op !== 'string') {
    throw new TypeError('FilterExpr requires the string member "op"');
  }
  const args = requireMember(record, 'args');
  if (!Array.isArray(args)) {
    throw new TypeError('FilterExpr requires the array member "args"');
  }
  writer.writeMapHeader(2);
  writer.writeUnsigned(0);
  codec.write(writer, 'FilterExprOp', op, budget - 1);
  writer.writeUnsigned(1);
  writer.writeArrayHeader(args.length);
  for (const item of args) {
    codec.write(writer, 'FilterValue', item, budget - 1);
  }
}

/** Write the BARE `Cond` struct map `{ if, then, else }`. */
export function writeCond(writer: WireWriter, value: unknown, budget: number): void {
  const codec = sliceCodec();
  if (typeof value !== 'object' || value === null) {
    throw new TypeError('Cond requires an object with "if", "then" and "else"');
  }
  const record = value as Record<string, unknown>;
  const condition = requireMember(record, 'if');
  const thenValue = requireMember(record, 'then');
  const elseValue = requireMember(record, 'else');
  writer.writeMapHeader(3);
  writer.writeUnsigned(0);
  codec.write(writer, 'Filter', condition, budget - 1);
  writer.writeUnsigned(1);
  codec.write(writer, 'FilterValue', thenValue, budget - 1);
  writer.writeUnsigned(2);
  codec.write(writer, 'FilterValue', elseValue, budget - 1);
}

/** Canonical check of one unsigned u64 slot value (number or bigint). */
function checkUnsigned64(value: unknown, what: string): bigint {
  if (typeof value === 'number') {
    if (!Number.isSafeInteger(value) || value < 0) throw new TypeError(`${what} requires a non-negative safe integer`);
    return BigInt(value);
  }
  if (typeof value === 'bigint') {
    if (value < 0n || value > 0xffff_ffff_ffff_ffffn) throw new TypeError(`${what} exceeds the unsigned 64-bit range`);
    return value;
  }
  throw new TypeError(`${what} requires a number or bigint`);
}

/** Write one strict row-10 navigation step (the `{0: F}` / `{1: i64}` map). */
function writeRow10NavStep(writer: WireWriter, step: unknown): void {
  if (typeof step === 'object' && step !== null && !Array.isArray(step)) {
    const record = step as Record<string, unknown>;
    if (record['field'] !== undefined) {
      const field = checkUnsigned64(record['field'], 'Navigation step field');
      if (field === 0n) throw new TypeError('Navigation step field id must be nonzero');
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      writer.writeUnsigned(field);
      return;
    }
    if (record['index'] !== undefined) {
      writer.writeMapHeader(1);
      writer.writeUnsigned(1);
      writer.writeSigned(checkUnsigned64(record['index'], 'Navigation step index'));
      return;
    }
    if (record['indexFromEnd'] !== undefined) {
      if (typeof record['indexFromEnd'] !== 'number' && typeof record['indexFromEnd'] !== 'bigint') {
        throw new TypeError('Navigation step indexFromEnd requires a number or bigint');
      }
      writer.writeMapHeader(1);
      writer.writeUnsigned(1);
      writer.writeSigned(typeof record['indexFromEnd'] === 'number' ? BigInt(record['indexFromEnd']) : record['indexFromEnd'] as bigint);
      return;
    }
  }
  throw new TypeError('Navigation step requires { field } | { index } | { indexFromEnd }');
}

/** Write one reference-context `NavStep` (strict reference subset). */
function writeRefNavStep(writer: WireWriter, step: unknown): void {
  if (step === 'all' || step === 'count' || step === 'identity') {
    writer.writeUnsigned(step === 'all' ? 2 : step === 'count' ? 3 : 5);
    return;
  }
  if (typeof step === 'object' && step !== null && !Array.isArray(step)) {
    const record = step as Record<string, unknown>;
    if (record['field'] !== undefined) {
      const field = checkUnsigned64(record['field'], 'Reference step field');
      if (field === 0n) throw new TypeError('Reference step field id must be nonzero');
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      writer.writeUnsigned(field);
      return;
    }
    if (record['index'] !== undefined) {
      writer.writeMapHeader(1);
      writer.writeUnsigned(1);
      writer.writeUnsigned(checkUnsigned64(record['index'], 'Reference step index'));
      return;
    }
    if (record['projectedColumn'] !== undefined) {
      writer.writeMapHeader(1);
      writer.writeUnsigned(4);
      writer.writeUnsigned(checkUnsigned64(record['projectedColumn'], 'Reference step projectedColumn'));
      return;
    }
    if (record['nestedResult'] !== undefined) {
      writer.writeMapHeader(1);
      writer.writeUnsigned(6);
      writer.writeUnsigned(checkUnsigned64(record['nestedResult'], 'Reference step nestedResult'));
      return;
    }
    if (record['indexFromEnd'] !== undefined) {
      throw new TypeError('a query-reference navigation index must be unsigned');
    }
  }
  throw new TypeError('Reference step requires { field } | { index } | { projectedColumn } | { nestedResult } | "all" | "count" | "identity"');
}

/** Write the `FieldTarget` named form. */
function writeFieldTarget(writer: WireWriter, target: unknown): void {
  if (Array.isArray(target)) {
    if (target.length === 0) throw new TypeError('FieldRef path must not be empty');
    writer.writeArrayHeader(target.length);
    for (const segment of target) {
      const id = checkUnsigned64(segment, 'FieldRef path segment');
      if (id === 0n) throw new TypeError('FieldRef path segments must be nonzero field ids');
      writer.writeUnsigned(id);
    }
    return;
  }
  if (typeof target === 'object' && target !== null) {
    const record = target as Record<string, unknown>;
    if (record['output'] !== undefined) {
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      writer.writeUnsigned(checkUnsigned64(record['output'], 'FieldRef output slot'));
      return;
    }
    if (record['identity'] === true) {
      writer.writeMapHeader(1);
      writer.writeUnsigned(1);
      writer.writeNil();
      return;
    }
  }
  throw new TypeError('FieldRef path requires a field-id array, { output } or { identity: true }');
}

/** Write the `RefStep` named form `{ op, steps }`. */
function writeRefStep(writer: WireWriter, op: unknown, steps: unknown): void {
  if (!Array.isArray(steps)) throw new TypeError('FilterValue QueryRef requires the array member "steps"');
  writer.writeMapHeader(2);
  writer.writeUnsigned(0);
  writer.writeUnsigned(checkUnsigned64(op, 'FilterValue QueryRef op'));
  writer.writeUnsigned(1);
  writer.writeArrayHeader(steps.length);
  for (const step of steps) writeRefNavStep(writer, step);
}

/** Write the row-10 navigation steps (field/index/indexFromEnd ONLY). */
function writeRow10Steps(writer: WireWriter, steps: unknown): void {
  if (!Array.isArray(steps)) throw new TypeError('FilterValue Navigation requires the array member "steps"');
  writer.writeArrayHeader(steps.length);
  for (const step of steps) writeRow10NavStep(writer, step);
}

export const FILTER_VALUE_ADAPTER: WireDictAdapter = {
  typeName: 'FilterValue',

  read(reader, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'FilterValue: nested slice depth budget exceeded');
    }
    const decoded = readExternalEnum(reader, filterValueVariants(budget), 'FilterValue');
    if (decoded.id === 0) {
      return { variant: 'Null' };
    }
    const payload = (decoded.value ?? {}) as Record<string, unknown>;
    const variantNames = [
      'Bool', 'Int', 'Float', 'Binary', 'String', 'Array',
      'FieldRef', 'QueryRef', 'FnCall', 'Expr', 'Cond', 'Param',
      'LiteralKey', 'Navigation', 'LiteralDocument', 'Reactive',
    ];
    const variant = variantNames[decoded.id - 1]!;
    if (variant === 'QueryRef') {
      // The id-8 payload map IS the bare RefStep struct `{0: op, 1: steps}`
      // (`read/core/query_ref.rs` RefStepVisitor); no `ref` wrapper exists.
      const refStep = payload as { op: unknown; steps: unknown[] };
      return { variant, op: refStep.op, steps: refStep.steps };
    }
    return { variant, ...payload };
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'FilterValue: nested slice depth budget exceeded');
    }
    const record = requireObject(value);
    const variant = record['variant'];
    const codec = sliceCodec();
    switch (variant) {
      case 'Null':
        if (Object.keys(record).length !== 1) {
          throw new TypeError('FilterValue Null carries no members');
        }
        writer.writeUnsigned(0);
        return;
      case 'Bool': {
        const raw = requireMember(record, 'value');
        if (typeof raw !== 'boolean') throw new TypeError('FilterValue Bool requires a boolean "value"');
        writePayloadFrame(writer, 1, () => writer.writeBool(raw));
        return;
      }
      case 'Int': {
        const raw = requireMember(record, 'value');
        if (typeof raw !== 'number' && typeof raw !== 'bigint') {
          throw new TypeError('FilterValue Int requires a number or bigint "value"');
        }
        writePayloadFrame(writer, 2, () => writer.writeSigned(raw));
        return;
      }
      case 'Float': {
        const raw = requireMember(record, 'value');
        if (typeof raw !== 'number') throw new TypeError('FilterValue Float requires a number "value"');
        writePayloadFrame(writer, 3, () => writer.writeF64(raw));
        return;
      }
      case 'Binary': {
        const raw = requireMember(record, 'value');
        if (!(raw instanceof Uint8Array)) throw new TypeError('FilterValue Binary requires a Uint8Array "value"');
        writePayloadFrame(writer, 4, () => writer.writeBin(raw));
        return;
      }
      case 'String': {
        const raw = requireMember(record, 'value');
        if (typeof raw !== 'string') throw new TypeError('FilterValue String requires a string "value"');
        writePayloadFrame(writer, 5, () => writer.writeStr(raw));
        return;
      }
      case 'Array': {
        const raw = requireMember(record, 'value');
        if (!Array.isArray(raw)) throw new TypeError('FilterValue Array requires an array "value"');
        writePayloadFrame(writer, 6, () => {
          writer.writeArrayHeader(raw.length);
          for (const item of raw) {
            codec.write(writer, 'FilterValue', item, budget - 1);
          }
        });
        return;
      }
      case 'FieldRef': {
        const path = requireMember(record, 'path');
        writePayloadFrame(writer, 7, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeFieldTarget(writer, path);
        });
        return;
      }
      case 'QueryRef': {
        const op = requireMember(record, 'op');
        const steps = requireMember(record, 'steps');
        writePayloadFrame(writer, 8, () => writeRefStep(writer, op, steps));
        return;
      }
      case 'FnCall':
        // `FnCall` is a DERIVED struct (not an externally tagged enum): the
        // id-9 frame payload is the `Single<T>` indexed map {0: bare FnCall
        // struct map} (oracle `filter_value_tests.rs` lines 51-58). The
        // `Single` dispatch consumes one budget level, as on the read side.
        writePayloadFrame(writer, 9, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeFnCall(writer, requireMember(record, 'call'), budget - 1);
        });
        return;
      case 'Expr':
        // `FilterExpr` is a DERIVED struct (not an externally tagged enum):
        // the outer id-10 frame is the `FilterValue` variant, and the payload
        // is the `Single<T>` indexed map {0: bare FilterExpr struct map}
        // (oracle `filter_value_tests.rs` lines 60-70). The `Single` dispatch
        // consumes one budget level, as on the read side.
        writePayloadFrame(writer, 10, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeFilterExpr(writer, requireMember(record, 'expr'), budget - 1);
        });
        return;
      case 'Cond':
        // `Cond` is likewise a DERIVED struct: the id-11 frame payload is the
        // `Single<T>` map {0: bare Cond struct map} (oracle lines 72-92).
        writePayloadFrame(writer, 11, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeCond(writer, requireMember(record, 'cond'), budget - 1);
        });
        return;
      case 'Param': {
        const slot = requireMember(record, 'slot');
        writePayloadFrame(writer, 12, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writer.writeUnsigned(checkUnsigned64(slot, 'FilterValue Param slot'));
        });
        return;
      }
      case 'LiteralKey': {
        const key = requireMember(record, 'key');
        writePayloadFrame(writer, 13, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          const id = checkUnsigned64(key, 'FilterValue LiteralKey key');
          if (id === 0n) throw new TypeError('FilterValue LiteralKey key must be a nonzero field id');
          writer.writeUnsigned(id);
        });
        return;
      }
      case 'Navigation': {
        const steps = requireMember(record, 'steps');
        writePayloadFrame(writer, 14, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeRow10Steps(writer, steps);
        });
        return;
      }
      case 'LiteralDocument': {
        const value = requireMember(record, 'value');
        writePayloadFrame(writer, 15, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeDVal(writer, value, 'FilterValue.LiteralDocument');
        });
        return;
      }
      case 'Reactive': {
        const field = requireMember(record, 'field');
        if (typeof field !== 'number' || !Number.isInteger(field) || field < 0 || field > 3) {
          throw new TypeError('FilterValue Reactive requires the event field index 0..=3');
        }
        writePayloadFrame(writer, 16, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writer.writeUnsigned(BigInt(field));
        });
        return;
      }
      default:
        throw new TypeError(`FilterValue requires a known "variant" discriminator, got ${String(variant)}`);
    }
  },
};
