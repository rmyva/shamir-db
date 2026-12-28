/**
 * The shared error/field-id helpers and the navigation-step readers of the
 * `FilterValue` adapter (`adapters/impl/c4e/filter-value.ts`, which is the
 * sole importer). The byte rules and their Rust sources are documented on
 * each function.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, type StrictReader } from '../../../primitives/reader.js';

/** The i64 bounds (`Int` payload; a row-10 index above i64::MAX refuses). */
export const I64_MIN = -0x8000_0000_0000_0000n;
export const I64_MAX = 0x7fff_ffff_ffff_ffffn;

export function decodeError(message: string): never {
  throw new WireStrictError('decode', message);
}

export function identifierError(message: string): never {
  throw new WireStrictError('invalid-identifier', message);
}

/** Decode one NONZERO unsigned field id (`FieldId`, field_path.rs 43-80). */
export function readFieldId(reader: StrictReader, what: string): bigint {
  const id = reader.readU64();
  if (id === 0n) decodeError(`${what}: field id 0 is not a published field`);
  return id;
}

/** One strict row-10 navigation step: the ONE-ENTRY map `{0: F}` / `{1: i64}`. */
export function readRow10NavStep(reader: StrictReader, what: string): unknown {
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
export function readRefNavStep(reader: StrictReader, what: string): unknown {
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
