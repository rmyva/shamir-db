/**
 * The shared typed-reply payload machinery of the C4k `QueryRecord` adapter
 * (extracted from `query-record.ts` when the reply families 0/1/2/4/8
 * joined the 5/6/7 family of the wn8 merge): the member-spec table, the
 * per-kind readers/writers and the member-id keyed struct codec.
 *
 * Conventions (identical for every reply family, `TypedReplyDto` /
 * `typed_reply_record`):
 * - a payload struct is a map keyed by DECLARATION INDEX; `skip` holes are
 *   legal, the header count is the WRITTEN entry count;
 * - unknown member ids are skipped within the depth budget; duplicate ids,
 *   missing required members and wrong member types are the `decode` class;
 * - a signed or string identifier at a struct member-key site is
 *   `invalid-identifier` (the `StrictIds` identifier rejection);
 * - bare enums are their declaration index and decode to the wire name;
 * - `[u8; 32]`/`[u8; 16]` checksum members are numeric arrays of byte
 *   integers decoding to `Uint8Array`;
 * - an `Option` member with `skip_serializing_if` decodes an absent member
 *   as `null` and re-encodes `null` as absent; an `Option` member WITHOUT
 *   the skip attr is always written (present-nil `c0`) and carries the
 *   `nilWhenAbsent` flag here.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, type StrictReader } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import { normalizeInt } from '../../../root/common.js';
import { sliceCodec } from '../../slice-codec.js';
// Direct sibling import: the registry imports this module (query-record →
// typed-reply-shared), so a registry import here is a load-time cycle that
// leaves QUERY_RECORD_ADAPTER undefined; the FieldRuleDto chain reaches no
// registry import.
import { FIELD_RULE_DTO_ADAPTER, readFieldRuleReply } from './field-rule-dto.js';
import { readWireFault, writeWireFault, type GrantWireFault } from './subscription/grant.js';

/** The wire index → member spec of one typed reply payload struct. */
export interface ReplyField {
  readonly index: number;
  readonly wire: string;
  readonly kind: ReplyKind;
  /** Required members miss a hole with the `decode` class; optional members
   * decode an absent member as `null` (the Rust `Option` + `skip`). */
  readonly req: boolean;
  /** `Vec` members with `skip_serializing_if = "Vec::is_empty"`: an empty
   * array is OMITTED from the numeric map (never written as the empty
   * array). Only the members with the skip attr carry this flag — e.g. the
   * plan `operations` vec has NO skip attribute and the golden writes the
   * empty array (`04 90`). */
  readonly skipEmpty?: boolean;
  /** `Option` members WITHOUT `skip_serializing_if`: present-nil on the
   * wire — an absent/null member RE-ENCODES as `c0` instead of being
   * omitted (the changes-since `gap_at`, the seed-status row facts). */
  readonly nilWhenAbsent?: boolean;
  /** Optional fields whose absent wire member stays absent in the named
   * form instead of being materialized as `null`. */
  readonly omitWhenAbsent?: boolean;
  /** A `Vec` member WITHOUT serde `default`: an absent member is the
   * missing-field `decode` refusal, never synthesized as the empty vec. */
  readonly requirePresent?: boolean;
}

export type ReplyKind =
  | 'u16' | 'u32' | 'u64' | 'string' | 'bool'
  | 'checksum' // `[u8; 32]`: the numeric array-of-32-byte-integers form
  | 'enumChecksumValidation' | 'enumWarning' | 'warningVec'
  | 'base58' // `SchemaMigrationTarget.database_identity` (record_id_wire)
  | 'strVec'
  | { readonly struct: readonly ReplyField[] }
  | { readonly vec: readonly ReplyField[] } // Vec of structs
  | { readonly namesVec: readonly string[] } // `Option<Vec<unit code>>`, decoded to names
  | 'optFault' // skip-`Option<WireFault>`: the fault map, absent decodes `null`
  // ── the 0/1/2/4/8 family additions (same semantics as above) ──
  | 'checksum16' // `[u8; 16]`: the numeric array-of-16 form (`Uint8Array`)
  | 'optChecksum16' // present-nil `Option<[u8; 16]>` (decoded `null`, written `c0`)
  | 'checksum16Skip' // skip-`Option<[u8; 16]>`: absent omitted
  | 'u64Wire' // `u64_wire::deserialize`: uint, non-negative int or decimal string
  | 'optU64' | 'optStr' // present-nil `Option`s (decoded `null`, written `c0`)
  | 'bin' // a MessagePack bin frame (`Uint8Array`), any length
  | 'optBinInts' // `Option<Vec<u8>>` via `serde_opt_bytes_compat`: nil | byte-int array
  | 'actor' // `Actor`: variant index 0 (System), `{1: id}` (Admin), `{2: id}` (User)
  | { readonly bareNames: readonly string[] } // a plain unit-only enum by declaration index
  | { readonly optionalStruct: readonly ReplyField[] } // present-nil `Option<struct>`
  // ── the 13/18/25 family additions (schema-receipt numeric structs) ──
  | 'optStrSkip' // skip-`Option<Option<String>>`: absent/nil decode `null`, written omitted
  | 'optBoolSkip' // skip-`Option<Option<bool>>`: same omit-on-null rule
  | 'fieldRuleVec' // `Vec<FieldRuleDto>` via the registered FieldRuleDto adapter
  | 'optErrorSkip' // skip-`Option<SchemaMigrationErrorCode>`: absent/nil decode `null`, written omitted; a value is the bare declaration index decoded to the §5.3 wire name
  // ── the frozen map-result service receipts (ids 11/12/15/16/17/20/26) ──
  | 'u64Big' // an exact u64 as bigint (never narrowed to number)
  | 'optU64Big' // skip-`Option<u64>`: absent omitted, present nil `null`
  | 'doubleStr' | 'doubleU32' | 'doubleU64' | 'doubleBool' // Option<Option<T>> (absent omitted, nil `null`)
  | { readonly doubleEnum: readonly string[] } // Option<Option<tag enum>>
  | { readonly doubleStruct: readonly ReplyField[] } // Option<Option<struct>>
  | { readonly doubleVecStruct: readonly ReplyField[] } // Option<Option<Vec<struct>>>
  | { readonly custom: ReplyCustomCodec } // a tagged/payload sub-record codec
  | { readonly slice: string } // a nested slice type via the published codec (strict)
  | { readonly sliceReply: string } // lane #2618: the same, in the REPLY context — a `deny_unknown_fields` frame SKIPS unknown member ids

/** Custom member codec for the tagged service-receipt sub-records. */
export interface ReplyCustomCodec {
  readonly read: (reader: StrictReader, what: string, depth: number) => unknown;
  readonly write: (writer: WireWriter, value: unknown, what: string) => void;
}

export const CHECKSUM_VALIDATION_NAMES: readonly string[] = [
  'valid', 'missing_body', 'mismatch', 'unknown_version', 'not_checked',
];

export const WARNING_NAMES: readonly string[] = [
  'server_global_registration_blast_radius', 'maintenance_fence_required',
  'recovery_requires_postcondition', 'dependency_list_must_be_reviewed',
  'data_dml_not_admitted',
];

/** The nine stable §5.3 `SchemaMigrationErrorCode` wire names in
 * declaration order (protocol/error.rs); the numeric wire is the bare
 * declaration index (`indexed_keys.rs` unit_variant), so index 0..8 maps
 * through this table. */
export const SCHEMA_MIGRATION_ERROR_NAMES: readonly string[] = [
  'schema_migration_in_progress', 'schema_migration_in_doubt',
  'schema_migration_checksum_mismatch', 'schema_migration_gap',
  'schema_migration_predecessor_mismatch', 'schema_migration_follower_read_only',
  'schema_migration_durability_unavailable', 'schema_migration_postcondition_failed',
  'schema_migration_identity_mismatch',
];

export function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `QueryRecord: ${message}`);
}

export function invalidIdentifier(message: string): WireStrictError {
  return new WireStrictError('invalid-identifier', `QueryRecord: ${message}`);
}

/** True for the double-`Option` kinds: absent outer `None` is an omitted
 * key, present nil (`c0`) is explicit `Some(None)` -> `null`, and a value
 * is `Some(Some(v))` — the Rust DTO named serde form. */
export function isDoubleOptionKind(kind: ReplyKind): boolean {
  if (kind === 'doubleStr' || kind === 'doubleU32' || kind === 'doubleU64' || kind === 'doubleBool') {
    return true;
  }
  return typeof kind === 'object'
    && ('doubleEnum' in kind || 'doubleStruct' in kind || 'doubleVecStruct' in kind);
}

function isOmittedWhenAbsent(kind: ReplyKind): boolean {
  return kind === 'optU64Big' || kind === 'checksum16Skip' || isDoubleOptionKind(kind);
}

/** Rust `StrictU8` in a value position: an unsigned marker fitting `u8`.
 * Signed and text/bin markers are `invalid-identifier`, bool/float/nil are
 * `invalid-shape`, and any other marker (an array or map) is `decode`. */
export function readStrictU8(reader: StrictReader, what: string): number {
  const marker = reader.peekByte();
  if (marker === undefined) throw decodeError('MessagePack input ended early');
  if (isUnsignedMarker(marker)) {
    const raw = reader.readU64();
    if (raw > 0xffn) throw decodeError(`${what}: unsigned marker out of u8 range`);
    return Number(raw);
  }
  if (isSignedMarker(marker)
    || ((marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda || marker === 0xdb)
    || marker === 0xc4 || marker === 0xc5 || marker === 0xc6) {
    reader.skipValue(MAX_SKIP_DEPTH, what);
    throw invalidIdentifier(`${what} must be an unsigned integer marker`);
  }
  if (marker === 0xc0 || marker === 0xc2 || marker === 0xc3 || marker === 0xca || marker === 0xcb) {
    reader.skipValue(MAX_SKIP_DEPTH, what);
    throw new WireStrictError('invalid-shape', `QueryRecord: ${what} is not an unsigned integer marker`);
  }
  reader.skipValue(MAX_SKIP_DEPTH, what);
  throw decodeError(`${what} must be an unsigned integer marker`);
}

/** True when the marker is an unsigned MessagePack integer (0x00-0x7f,
 * uint8/16/32/64). */
export function isUnsignedMarker(marker: number): boolean {
  return (marker >= 0x00 && marker <= 0x7f) || marker === 0xcc || marker === 0xcd
    || marker === 0xce || marker === 0xcf;
}

export function isSignedMarker(marker: number): boolean {
  return (marker >= 0xe0 && marker <= 0xff) || marker === 0xd0 || marker === 0xd1
    || marker === 0xd2 || marker === 0xd3;
}

export function isArrayMarker(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

export function readUnsignedId(reader: StrictReader, what: string): number | bigint {
  return reader.readIdentifier(what);
}

function readBoundedInt(reader: StrictReader, max: bigint, wire: string): number | bigint {
  const value = reader.readU64();
  if (value < 0n || value > max) {
    throw decodeError(`member "${wire}" value ${value} out of range`);
  }
  return normalizeInt(value);
}

export function readChecksum(reader: StrictReader, wire: string): Uint8Array {
  const count = reader.readArrayHeader();
  if (count !== 32) {
    throw decodeError(`member "${wire}" checksum must hold exactly 32 bytes, got ${count}`);
  }
  const out = new Uint8Array(32);
  for (let i = 0; i < 32; i += 1) {
    const byte = reader.readU64();
    if (byte < 0n || byte > 0xffn) {
      throw decodeError(`member "${wire}" checksum byte ${i} out of range for u8`);
    }
    out[i] = Number(byte);
  }
  return out;
}

/** `[u8; 16]` (the seed-status lineage identity): the same numeric
 * array-of-byte-integers form at width 16. */
export function readChecksum16(reader: StrictReader, wire: string): Uint8Array {
  const count = reader.readArrayHeader();
  if (count !== 16) {
    throw decodeError(`member "${wire}" byte identity must hold exactly 16 bytes, got ${count}`);
  }
  const out = new Uint8Array(16);
  for (let i = 0; i < 16; i += 1) {
    const byte = reader.readU64();
    if (byte < 0n || byte > 0xffn) {
      throw decodeError(`member "${wire}" byte ${i} out of range for u8`);
    }
    out[i] = Number(byte);
  }
  return out;
}

export function readStringVector(reader: StrictReader, wire: string): string[] {
  const count = reader.readArrayHeader();
  const out: string[] = [];
  for (let i = 0; i < count; i += 1) out.push(reader.readStr());
  return out;
}

export function enumName(table: readonly string[], value: number, wire: string): string {
  if (!Number.isSafeInteger(value) || !table[value]) {
    throw decodeError(`member "${wire}" enum id ${value} outside the declaration order`);
  }
  return table[value]!;
}

function bareIndex(table: readonly string[], raw: unknown, wire: string): string {
  if (typeof raw === 'bigint') raw = Number(raw);
  if (typeof raw !== 'number' || !Number.isSafeInteger(raw)) {
    throw decodeError(`member "${wire}" enum id outside the declaration order`);
  }
  return enumName(table, raw, wire);
}

/** `u64_wire::deserialize` (changes_since family): an unsigned int, a
 * NON-negative signed int, or the decimal string of a value above
 * `i64::MAX` (the server's `Big` leaf). Serialization stays the plain u64
 * form. */
export function readU64Wire(reader: StrictReader, wire: string): number | bigint {
  const marker = reader.peekByte();
  if (marker === undefined) {
    throw decodeError('MessagePack input ended early');
  }
  const signed = (marker >= 0xe0 && marker <= 0xff) || marker === 0xd0 || marker === 0xd1
    || marker === 0xd2 || marker === 0xd3;
  if (signed) {
    const value = readSignedI64(reader);
    if (value < 0n) {
      throw decodeError(`member "${wire}" position ${value} is negative`);
    }
    return normalizeInt(value);
  }
  if ((marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda
    || marker === 0xdb) {
    const text = reader.readStr();
    if (!/^\d+$/.test(text)) {
      throw decodeError(`member "${wire}" position must be a decimal string, got "${text}"`);
    }
    const value = BigInt(text);
    if (value < 0n || value > 0xffff_ffff_ffff_ffffn) {
      throw decodeError(`member "${wire}" decimal position ${text} out of range for u64`);
    }
    return normalizeInt(value);
  }
  return readBoundedInt(reader, 0xffff_ffff_ffff_ffffn, wire);
}

/** A signed MessagePack integer (`i64`) as `bigint` (the catalogue
 * `QueryValue::Int` leaves and the signed `u64_wire` form). Callers
 * pre-check the signed marker (negative fixint, int8/16/32/64), where
 * the public `readI64` decodes byte-for-byte identically. */
export function readSignedI64(reader: StrictReader): bigint {
  return reader.readI64();
}

/** `Option` guard: consume a present nil and return `null`, else `false`
 * (the caller reads the value itself). */
export function readPresentNil(reader: StrictReader): boolean {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return true;
  }
  return false;
}

/** An array of byte integers (the `serde_opt_bytes_compat` transparent
 * `Some` of a `&[u8]` slice) as `Uint8Array`. */
export function readByteIntsArray(reader: StrictReader, wire: string): Uint8Array {
  const count = reader.readArrayHeader();
  const out = new Uint8Array(count);
  for (let i = 0; i < count; i += 1) {
    const byte = reader.readU64();
    if (byte < 0n || byte > 0xffn) {
      throw decodeError(`member "${wire}" byte ${i} out of range for u8`);
    }
    out[i] = Number(byte);
  }
  return out;
}

/** `shamir_types::access::Actor` in declaration order: `0`, `{1: id}`,
 * `{2: id}`; decodes to `'System'` / `{Admin: n}` / `{User: n}`. */
const ACTOR_NAMES: readonly string[] = ['System', 'Admin', 'User'];

export function readActor(reader: StrictReader, wire: string): string | Record<string, number | bigint> {
  const marker = reader.peekByte();
  if (marker !== undefined && isUnsignedMarker(marker)) {
    const index = reader.readU64();
    if (index !== 0n) throw decodeError(`member "${wire}" actor ${index} is not a unit variant`);
    return 'System';
  }
  const count = reader.readMapHeader();
  if (count !== 1) throw decodeError(`member "${wire}" actor must be a one-entry variant map`);
  const index = reader.readU64();
  if (index !== 1n && index !== 2n) throw decodeError(`member "${wire}" actor ${index} is not a declared variant`);
  return { [ACTOR_NAMES[Number(index)]!]: normalizeInt(reader.readU64()) };
}

/** Read one member value by kind (shared by every payload level). */
export function readMember(reader: StrictReader, field: ReplyField, depth: number): unknown {
  switch (field.kind) {
    case 'u16': return readBoundedInt(reader, 0xffffn, field.wire);
    case 'u32': return readBoundedInt(reader, 0xffff_ffffn, field.wire);
    case 'u64': return readBoundedInt(reader, 0xffff_ffff_ffff_ffffn, field.wire);
    case 'u64Big': return reader.readU64();
    case 'optU64Big':
      if (readPresentNil(reader)) return null;
      return reader.readU64();
    case 'doubleStr':
      if (readPresentNil(reader)) return null;
      return reader.readStr();
    case 'doubleU32':
      if (readPresentNil(reader)) return null;
      return readBoundedInt(reader, 0xffff_ffffn, field.wire);
    case 'doubleU64':
      if (readPresentNil(reader)) return null;
      return reader.readU64();
    case 'doubleBool':
      if (readPresentNil(reader)) return null;
      return reader.readBool();
    case 'u64Wire': return readU64Wire(reader, field.wire);
    case 'optU64':
      if (readPresentNil(reader)) return null;
      return readU64Wire(reader, field.wire);
    case 'optStrSkip':
      if (readPresentNil(reader)) return null;
      return reader.readStr();
    case 'optBoolSkip':
      if (readPresentNil(reader)) return null;
      return reader.readBool();
    case 'optFault':
      if (readPresentNil(reader)) return null;
      return readWireFault(reader, 0);
    case 'optErrorSkip':
      if (readPresentNil(reader)) return null;
      return enumName(
        SCHEMA_MIGRATION_ERROR_NAMES,
        Number(readBoundedInt(reader, 8n, field.wire)),
        field.wire,
      );
    case 'fieldRuleVec': {
      const count = reader.readArrayHeader();
      const items: unknown[] = [];
      // Lane #2618: the typed receipts are the REPLY context — the
      // FieldRuleDto records skip unknown member ids (duplicates refused,
      // depth respected); the standalone adapter read stays strict.
      for (let i = 0; i < count; i += 1) items.push(readFieldRuleReply(reader, depth - 1));
      return items;
    }
    case 'optStr':
      if (readPresentNil(reader)) return null;
      return reader.readStr();
    case 'string':
    case 'base58': return reader.readStr();
    case 'bool': return reader.readBool();
    case 'checksum': return readChecksum(reader, field.wire);
    case 'checksum16': case 'checksum16Skip': return readChecksum16(reader, field.wire);
    case 'optChecksum16':
      if (readPresentNil(reader)) return null;
      return readChecksum16(reader, field.wire);
    case 'bin': return reader.readBin();
    case 'optBinInts':
      if (readPresentNil(reader)) return null;
      return readByteIntsArray(reader, field.wire);
    case 'actor': return readActor(reader, field.wire);
    case 'enumChecksumValidation': {
      const raw = reader.readU64();
      if (raw < 0n || raw > 4n) throw decodeError(`member "${field.wire}" enum id ${raw} outside the declaration order`);
      return enumName(CHECKSUM_VALIDATION_NAMES, Number(raw), field.wire);
    }
    case 'enumWarning': {
      const raw = reader.readU64();
      if (raw < 0n || raw > 4n) throw decodeError(`member "${field.wire}" enum id ${raw} outside the declaration order`);
      return enumName(WARNING_NAMES, Number(raw), field.wire);
    }
    case 'warningVec': {
      // `Vec<SchemaMigrationWarning>`: the bare enum ids (golden `06 91 01`).
      const count = reader.readArrayHeader();
      const items: string[] = [];
      for (let i = 0; i < count; i += 1) {
        const raw = reader.readU64();
        if (raw < 0n || raw > 4n) throw decodeError(`member "${field.wire}" enum id ${raw} outside the declaration order`);
        items.push(enumName(WARNING_NAMES, Number(raw), field.wire));
      }
      return items;
    }
    case 'strVec': return readStringVector(reader, field.wire);
    default: {
      if ('namesVec' in field.kind) {
        if (readPresentNil(reader)) return null;
        const count = reader.readArrayHeader();
        const names: string[] = [];
        for (let i = 0; i < count; i += 1) names.push(bareIndex(field.kind.namesVec, reader.readU64(), field.wire));
        return names;
      }
      if ('bareNames' in field.kind) {
        return bareIndex(field.kind.bareNames, reader.readU64(), field.wire);
      }
      if ('optionalStruct' in field.kind) {
        if (readPresentNil(reader)) return null;
        return readFieldMap(reader, field.kind.optionalStruct, field.wire, depth);
      }
      if ('doubleEnum' in field.kind) {
        if (readPresentNil(reader)) return null;
        return bareIndex(field.kind.doubleEnum, reader.readU64(), field.wire);
      }
      if ('doubleStruct' in field.kind) {
        if (readPresentNil(reader)) return null;
        return readFieldMap(reader, field.kind.doubleStruct, field.wire, depth);
      }
      if ('doubleVecStruct' in field.kind) {
        if (readPresentNil(reader)) return null;
        const count = reader.readArrayHeader();
        const items: unknown[] = [];
        for (let i = 0; i < count; i += 1) {
          // Lane #2618(b): the array is a physical container — each
          // element struct costs one budget level (the `fieldRuleVec`
          // precedent).
          items.push(readFieldMap(reader, field.kind.doubleVecStruct, `${field.wire}[${i}]`, depth - 1));
        }
        return items;
      }
      if ('custom' in field.kind) {
        return field.kind.custom.read(reader, field.wire, depth);
      }
      if ('slice' in field.kind) return sliceCodec().read(reader, field.kind.slice, depth);
      if ('sliceReply' in field.kind) return sliceCodec().read(reader, field.kind.sliceReply, depth, true);
      if ('struct' in field.kind) return readFieldMap(reader, field.kind.struct, field.wire, depth);
      const count = reader.readArrayHeader();
      const items: unknown[] = [];
      // Lane #2618(b): the array is a physical container — each element
      // struct costs one budget level (the `fieldRuleVec` precedent).
      for (let i = 0; i < count; i += 1) items.push(readFieldMap(reader, field.kind.vec, `${field.wire}[${i}]`, depth - 1));
      return items;
    }
  }
}

/** Read a payload map, skipping unknown values with the remaining depth
 * budget and rejecting duplicate ids (including unknown ids). */
export function readFieldMap(reader: StrictReader, fields: readonly ReplyField[], what: string, depth: number): Record<string, unknown> {
  if (depth <= 0) throw decodeError('nested slice depth budget exceeded');
  let count: number;
  try {
    count = reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw decodeError(`${what} payload must be a keyed member map, not a scalar`);
    }
    throw error;
  }
  const seen = new Set<bigint>();
  const values = new Map<number, unknown>();
  for (let entry = 0; entry < count; entry += 1) {
    const key = readUnsignedId(reader, `${what} member id`);
    const id = BigInt(key);
    if (seen.has(id)) throw decodeError(`${what} duplicate member index ${key}`);
    seen.add(id);
    const field = typeof key === 'number' ? fields.find((candidate) => candidate.index === key) : undefined;
    if (field === undefined) {
      // The TOTAL physical ledger (`skipUnknownValue`): identical to the
      // threaded envelope depth, uniform with every other member skip.
      reader.skipUnknownValue(what);
      continue;
    }
    values.set(field.index, readMember(reader, field, depth - 1));
  }
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    if (!seen.has(BigInt(field.index))) {
      // Skip-`Option` identity members and explicitly omitted optional fields
      // keep absent keys out of the named form when missing on the wire.
      if (field.omitWhenAbsent === true || isOmittedWhenAbsent(field.kind)) continue;
      if (field.req) {
        // `Vec` members with `skip_serializing_if = Vec::is_empty` decode an
        // absent member as the empty vec; true `Option`s as `null`.
        if (
          field.requirePresent !== true && (
            (typeof field.kind === 'object' && 'vec' in field.kind) ||
            (field.skipEmpty === true && typeof field.kind === 'string' && field.kind.endsWith('Vec'))
          )
        ) {
          out[field.wire] = [];
        } else {
          throw decodeError(`${what} missing required member "${field.wire}"`);
        }
        continue;
      }
      out[field.wire] = null;
      continue;
    }
    out[field.wire] = values.get(field.index);
  }
  return out;
}

function requireNumberOrBigint(raw: unknown, wire: string): number | bigint {
  if (typeof raw !== 'number' && typeof raw !== 'bigint') {
    throw new TypeError(`QueryRecord member "${wire}" requires a number or bigint`);
  }
  return raw;
}

/** Write one member value by kind (the exact inverse of `readMember`). */
export function writeMember(writer: WireWriter, field: ReplyField, raw: unknown, depth: number): void {
  switch (field.kind) {
    case 'u16': case 'u32': case 'u64': case 'u64Wire': case 'u64Big': case 'optU64Big':
      writer.writeUnsigned(requireNumberOrBigint(raw, field.wire));
      return;
    case 'doubleStr':
      if (raw === null || raw === undefined) { writer.writeNil(); return; }
      if (typeof raw !== 'string') throw new TypeError(`QueryRecord member "${field.wire}" requires a string`);
      writer.writeStr(raw);
      return;
    case 'doubleU32': case 'doubleU64':
      if (raw === null || raw === undefined) { writer.writeNil(); return; }
      writer.writeUnsigned(requireNumberOrBigint(raw, field.wire));
      return;
    case 'doubleBool':
      if (raw === null || raw === undefined) { writer.writeNil(); return; }
      if (typeof raw !== 'boolean') throw new TypeError(`QueryRecord member "${field.wire}" requires a boolean`);
      writer.writeBool(raw);
      return;
    case 'optU64':
      if (raw === null || raw === undefined) {
        writer.writeNil();
        return;
      }
      writer.writeUnsigned(requireNumberOrBigint(raw, field.wire));
      return;
    case 'optStr':
      if (raw === null || raw === undefined) {
        writer.writeNil();
        return;
      }
      if (typeof raw !== 'string') throw new TypeError(`QueryRecord member "${field.wire}" requires a string`);
      writer.writeStr(raw);
      return;
    case 'optStrSkip':
      if (typeof raw !== 'string') throw new TypeError(`QueryRecord member "${field.wire}" requires a string`);
      writer.writeStr(raw);
      return;
    case 'optBoolSkip':
      if (typeof raw !== 'boolean') throw new TypeError(`QueryRecord member "${field.wire}" requires a boolean`);
      writer.writeBool(raw);
      return;
    case 'optFault':
      if (typeof raw !== 'object' || raw === null) throw new TypeError(`QueryRecord member "${field.wire}" requires a WireFault object`);
      writeWireFault(writer, raw as GrantWireFault, 0);
      return;
    case 'optErrorSkip': {
      if (typeof raw !== 'string') {
        throw new TypeError(`QueryRecord member "${field.wire}" requires a §5.3 error wire name`);
      }
      const index = SCHEMA_MIGRATION_ERROR_NAMES.indexOf(raw);
      if (index < 0) {
        throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${SCHEMA_MIGRATION_ERROR_NAMES.join(', ')}`);
      }
      writer.writeUnsigned(index);
      return;
    }
    case 'fieldRuleVec': {
      if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires an array`);
      const adapter = FIELD_RULE_DTO_ADAPTER;
      writer.writeArrayHeader(raw.length);
      for (const item of raw) adapter.write(writer, item, depth - 1);
      return;
    }
    case 'string': case 'base58':
      if (typeof raw !== 'string') throw new TypeError(`QueryRecord member "${field.wire}" requires a string`);
      writer.writeStr(raw);
      return;
    case 'bool':
      if (typeof raw !== 'boolean') throw new TypeError(`QueryRecord member "${field.wire}" requires a boolean`);
      writer.writeBool(raw);
      return;
    case 'checksum': {
      if (!(raw instanceof Uint8Array) || raw.length !== 32) {
        throw new TypeError(`QueryRecord member "${field.wire}" requires a 32-byte Uint8Array`);
      }
      writer.writeArrayHeader(32);
      for (const byte of raw) writer.writeUnsigned(byte);
      return;
    }
    case 'checksum16': case 'checksum16Skip': case 'optChecksum16': {
      if (field.kind === 'optChecksum16' && (raw === null || raw === undefined)) {
        writer.writeNil();
        return;
      }
      if (!(raw instanceof Uint8Array) || raw.length !== 16) {
        throw new TypeError(`QueryRecord member "${field.wire}" requires a 16-byte Uint8Array`);
      }
      writer.writeArrayHeader(16);
      for (const byte of raw) writer.writeUnsigned(byte);
      return;
    }
    case 'bin':
      if (!(raw instanceof Uint8Array)) throw new TypeError(`QueryRecord member "${field.wire}" requires a Uint8Array`);
      writer.writeBin(raw);
      return;
    case 'optBinInts': {
      if (raw === null || raw === undefined) {
        writer.writeNil();
        return;
      }
      if (!(raw instanceof Uint8Array)) throw new TypeError(`QueryRecord member "${field.wire}" requires a Uint8Array`);
      writer.writeArrayHeader(raw.length);
      for (const byte of raw) writer.writeUnsigned(byte);
      return;
    }
    case 'actor': {
      if (raw === 'System') {
        writer.writeUnsigned(0);
        return;
      }
      if (typeof raw !== 'object' || raw === null) {
        throw new TypeError(`QueryRecord member "${field.wire}" requires 'System' or an Admin/User variant object`);
      }
      const keys = Object.keys(raw as Record<string, unknown>);
      if (keys.length !== 1 || (keys[0] !== 'Admin' && keys[0] !== 'User')) {
        throw new TypeError(`QueryRecord member "${field.wire}" requires a single-entry Admin/User variant object`);
      }
      writer.writeMapHeader(1);
      writer.writeUnsigned(ACTOR_NAMES.indexOf(keys[0]!));
      writer.writeUnsigned(requireNumberOrBigint((raw as Record<string, unknown>)[keys[0]!], field.wire));
      return;
    }
    case 'enumChecksumValidation': {
      const index = CHECKSUM_VALIDATION_NAMES.indexOf(raw as string);
      if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${CHECKSUM_VALIDATION_NAMES.join(', ')}`);
      writer.writeUnsigned(index);
      return;
    }
    case 'enumWarning': {
      const index = WARNING_NAMES.indexOf(raw as string);
      if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${WARNING_NAMES.join(', ')}`);
      writer.writeUnsigned(index);
      return;
    }
    case 'warningVec': {
      if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires an array of warning wire names`);
      writer.writeArrayHeader(raw.length);
      for (const item of raw) {
        const index = WARNING_NAMES.indexOf(item as string);
        if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${WARNING_NAMES.join(', ')}`);
        writer.writeUnsigned(index);
      }
      return;
    }
    case 'strVec': {
      if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires a string array`);
      writer.writeArrayHeader(raw.length);
      for (const item of raw) writer.writeStr(item);
      return;
    }
    default: {
      if ('namesVec' in field.kind) {
        const table = field.kind.namesVec;
        if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires an array of names`);
        writer.writeArrayHeader(raw.length);
        for (const item of raw) {
          const index = table.indexOf(item as string);
          if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${table.join(', ')}`);
          writer.writeUnsigned(index);
        }
        return;
      }
      if ('bareNames' in field.kind) {
        if (typeof raw !== 'string') throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${field.kind.bareNames.join(', ')}`);
        const index = field.kind.bareNames.indexOf(raw);
        if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${field.kind.bareNames.join(', ')}`);
        writer.writeUnsigned(index);
        return;
      }
      if ('optionalStruct' in field.kind) {
        if (raw === null || raw === undefined) {
          writer.writeNil();
          return;
        }
        return writeFieldMap(writer, field.kind.optionalStruct, raw, depth);
      }
      if ('doubleEnum' in field.kind) {
        if (raw === null || raw === undefined) { writer.writeNil(); return; }
        if (typeof raw !== 'string') throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${field.kind.doubleEnum.join(', ')}`);
        const index = field.kind.doubleEnum.indexOf(raw);
        if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${field.kind.doubleEnum.join(', ')}`);
        writer.writeUnsigned(index);
        return;
      }
      if ('doubleStruct' in field.kind) {
        if (raw === null || raw === undefined) { writer.writeNil(); return; }
        return writeFieldMap(writer, field.kind.doubleStruct, raw, depth);
      }
      if ('doubleVecStruct' in field.kind) {
        if (raw === null || raw === undefined) { writer.writeNil(); return; }
        if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires an array`);
        writer.writeArrayHeader(raw.length);
        // Lane #2618(b): the array is a physical container on the write
        // side too (mirror of the read-side budget).
        for (const item of raw) writeFieldMap(writer, field.kind.doubleVecStruct, item, depth - 1);
        return;
      }
      if ('custom' in field.kind) {
        field.kind.custom.write(writer, raw, field.wire);
        return;
      }
      if ('slice' in field.kind) { sliceCodec().write(writer, field.kind.slice, raw, depth); return; }
      if ('sliceReply' in field.kind) { sliceCodec().write(writer, field.kind.sliceReply, raw, depth); return; }
      if ('struct' in field.kind) return writeFieldMap(writer, field.kind.struct, raw, depth);
      if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires an array`);
      writer.writeArrayHeader(raw.length);
      // Lane #2618(b): the array is a physical container on the write side
      // too (mirror of the read-side budget).
      for (const item of raw) writeFieldMap(writer, field.kind.vec, item, depth - 1);
      return;
    }
  }
}

/** The canonical member-map write: declaration order, skipped members
 * omitted (the `Vec::is_empty` vecs as absent, plain skip-`Option`s as
 * absent, the `nilWhenAbsent` present-nil `Option`s as `c0`), so the
 * header count is the written-entry count. */
export function writeFieldMap(writer: WireWriter, fields: readonly ReplyField[], value: unknown, depth: number): void {
  if (depth <= 0) throw decodeError('nested slice depth budget exceeded');
  if (typeof value !== 'object' || value === null) {
    throw new TypeError(`QueryRecord typed reply payload requires an object named-form value`);
  }
  const record = value as Record<string, unknown>;
  const entries: { field: ReplyField; raw: unknown }[] = [];
  for (const field of fields) {
    const present = field.wire in record;
    const raw = record[field.wire];
    if (isDoubleOptionKind(field.kind)) {
      // Outer `None` (absent/undefined) omits the member; explicit `null`
      // is `Some(None)` and writes the present-nil `c0`.
      if (!present || raw === undefined) continue;
      entries.push({ field, raw });
      continue;
    }
    const isVec = (typeof field.kind === 'object' && 'vec' in field.kind) ||
      (field.skipEmpty === true && typeof field.kind === 'string' && field.kind.endsWith('Vec'));
    if (!present || raw === null || raw === undefined) {
      if (isVec) {
        // `Vec::is_empty` skip: omitted; the no-skip vecs (plan `operations`)
        // ALWAYS write, the golden's empty array `04 90`.
        if (field.skipEmpty !== true) entries.push({ field, raw: [] });
        continue;
      }
      if (field.nilWhenAbsent) {
        // A present-nil `Option`: always written, as `c0`.
        entries.push({ field, raw: null });
        continue;
      }
      if (!field.req) continue;
      throw new TypeError(`QueryRecord typed reply payload requires "${field.wire}"`);
    }
    if (isVec && Array.isArray(raw) && raw.length === 0 && field.skipEmpty === true) continue;
    entries.push({ field, raw });
  }
  writer.writeMapHeader(entries.length);
  for (const { field, raw } of entries) {
    writer.writeUnsigned(field.index);
    writeMember(writer, field, raw, depth - 1);
  }
}
