/**
 * The keyed struct-payload engine of the root codec (C1/C2/C3): reads and
 * writes the member map of a payload variant from its GENERATED field table
 * (declaration-index keys, `option` nil handling, pinned Rust `default`
 * values, `skip_serializing_if` omission, nested slice recursion through the
 * optional `SliceCodec`, `deny_unknown_fields`), and builds the per-variant
 * reader/encoder tables of a root.
 */

import { WireStrictError } from '../primitives/errors.js';
import { SLICE_DEPTH_BUDGET, type StrictReader } from '../primitives/reader.js';
import { type WireWriter } from '../primitives/writer.js';
import { normalizeInt } from './common.js';
import { readDVal, writeDVal } from '../adapters/impl/c4e/dval.js';
import {
  NIL,
  type RootPayloadFieldTables,
  type RootStructField,
  readTerminalValue,
  writeTerminalValue,
} from './common.js';

/**
 * The nested slice codec: reads and writes the value of a member whose type
 * names a slice type (a unit enum by its wire name, a transparent newtype by
 * its inner terminal, a plain struct by its member table). Implemented in
 * `./nested.ts` over the generated tables; `depth` is the remaining nesting
 * budget, never derived from input.
 */
export interface SliceCodec {
  readonly owns: (type: string) => boolean;
  /** Lane #2618: whether an unknown member of a `deny_unknown_fields`
   * payload SKIPS or refuses follows the reader's reply scope. */
  readonly read: (reader: StrictReader, type: string, depth: number, tolerant?: boolean) => unknown;
  readonly write: (writer: WireWriter, type: string, value: unknown, depth: number) => void;
}

export type RootPayloadReader = (reader: StrictReader) => Record<string, unknown>;
export type RootPayloadEncoder = (writer: WireWriter, value: Record<string, unknown>) => void;
export type RootPayloadReaders = Readonly<Record<string, RootPayloadReader>>;
export type RootPayloadEncoders = Readonly<Record<string, RootPayloadEncoder>>;

/**
 * The pinned Rust `default` value of one member, copied when it is an array:
 * the generated table row is a shared frozen module constant, so handing the
 * raw array to a caller would let one decode/encode mutate every later
 * application of the same default (regression-tested in `root.test.ts`).
 */
function freshDefault(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(freshDefault);
  if (typeof value === 'object' && value !== null && !(value instanceof Uint8Array)) {
    const copy: Record<string, unknown> = {};
    for (const [key, child] of Object.entries(value)) copy[key] = freshDefault(child);
    return copy;
  }
  return value;
}

function defaultValue(field: RootStructField): unknown {
  return freshDefault(field.dv);
}

/**
 * Round numeric-fkts20: the pinned literal-dval operand slot — the EXACT
 * serde fact pair of `CreateIndexOp.functional_args` (index_ops.rs 195-199
 * `serialize_with = crate::ops::write::operand::serialize_literal_dvals`, 260
 * `deserialize_with = deserialize_nonnull_literal_dvals`), pinned in the
 * generated table by `PINNED_WRITE_SLOT_OPERAND_HELPERS`
 * (`../ids/pinned-member-facts.ts`). The member is `Option<Vec<DVal>>`: its
 * wire bytes are the literal `DVal` tree (`ops/write/operand.rs`), whose MAP
 * keys are the canonical `K(F)` field-key BINs — the string-keyed
 * `QueryValue` named form cannot round-trip them, so the member MUST ride the
 * `DVal` reader/writer (`../adapters/impl/c4e/dval.ts`), NOT the
 * `QueryValue` adapter. The exact pair on the exact member wire only: any
 * other member keeps the plain path.
 */
function ridesLiteralDvals(field: RootStructField): boolean {
  let serialize = false;
  let deserialize = false;
  for (const fact of field.serde) {
    if (fact[0] === 'serialize_with' && fact[1] === 'crate::ops::write::operand::serialize_literal_dvals') serialize = true;
    if (fact[0] === 'deserialize_with' && fact[1] === 'deserialize_nonnull_literal_dvals') deserialize = true;
  }
  return serialize && deserialize && field.wire === 'functional_args' && field.type === 'QueryValue';
}

/**
 * The unwrapped base value of one member: a nested slice type (through the
 * slice codec, `Vec` as an array of slice values) or a terminal.
 */
function readBaseValue(
  reader: StrictReader,
  field: RootStructField,
  codec: SliceCodec | undefined,
  depth: number,
  tolerant?: boolean,
): unknown {
  if (codec !== undefined && codec.owns(field.type)) {
    if (field.vec === true) {
      const count = reader.readArrayHeader();
      const items: unknown[] = [];
      for (let i = 0; i < count; i += 1) {
        items.push(codec.read(reader, field.type, depth, tolerant));
      }
      return items;
    }
    return codec.read(reader, field.type, depth, tolerant);
  }
  if (field.vec === true) {
    const count = reader.readArrayHeader();
    const items: unknown[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(readTerminalValue(reader, { ...field, vec: undefined }));
    }
    return items;
  }
  return readTerminalValue(reader, field);
}

/**
 * The pinned Rust `valid_fts_tokenizer` predicate (`admin/types/ddl/
 * index_ops.rs` lines 98-146), matched exactly:
 * - the closed literals `whitespace`, `unicode`, `ngram`;
 * - `ngram` + a suffix that parses as a `u8` GREATER THAN ZERO (so
 *   `ngram1`..`ngram255`, with Rust's `parse::<u8>` semantics: ASCII digits
 *   only, ONE optional leading `+` sign accepted (so `ngram+4` is valid),
 *   leading zeros allowed, no `-` sign, no whitespace, no empty suffix,
 *   `ngram0` and `ngram256` (overflow) rejected);
 * - `stemmed_` + one of the eighteen snowball languages, each in its long
 *   or short form (english/en, russian/ru, arabic/ar, danish/da, dutch/nl,
 *   finnish/fi, french/fr, german/de, greek/el, hungarian/hu, italian/it,
 *   norwegian/no, portuguese/pt, romanian/ro, spanish/es, swedish/sv,
 *   tamil/ta, turkish/tr).
 */
const PINNED_FTS_LANGUAGES: ReadonlySet<string> = new Set([
  'english', 'en', 'russian', 'ru', 'arabic', 'ar', 'danish', 'da',
  'dutch', 'nl', 'finnish', 'fi', 'french', 'fr', 'german', 'de',
  'greek', 'el', 'hungarian', 'hu', 'italian', 'it', 'norwegian', 'no',
  'portuguese', 'pt', 'romanian', 'ro', 'spanish', 'es', 'swedish', 'sv',
  'tamil', 'ta', 'turkish', 'tr',
]);

function validFtsTokenizer(value: string): boolean {
  if (value === 'whitespace' || value === 'unicode' || value === 'ngram') return true;
  // Rust `parse::<u8>`: at most ONE optional leading `+` (never `-`), then
  // ASCII digits only, leading zeros allowed, value in 1..=255; an empty
  // digit run, whitespace, a second sign or overflow fails closed.
  const ngram = /^ngram(\+?)([0-9]+)$/.exec(value);
  if (ngram !== null) {
    const digits = ngram[2];
    const significant = digits.replace(/^0+/, '');
    return significant.length > 0 && significant.length <= 3 && Number(significant) <= 255;
  }
  const stemmed = /^stemmed_([a-z]+)$/.exec(value);
  return stemmed !== null && PINNED_FTS_LANGUAGES.has(stemmed[1]);
}

/** The pinned `deserialize_vector_metric` accepted set (index_ops.rs 163-178). */
function validVectorMetric(value: string): boolean {
  return value === 'l2' || value === 'dot' || value === 'cosine';
}

/** Rust `eq_ignore_ascii_case("sq8")` (index_ops.rs 180-197): ONLY ASCII
 * letter case is folded — byte for byte `sq8`, `SQ8`, `sQ8`, `Sq8`. */
function validVectorQuantization(value: string): boolean {
  if (value.length !== 3) return false;
  const target = 'sq8';
  for (let i = 0; i < 3; i += 1) {
    const low = value.charCodeAt(i);
    const high = target.charCodeAt(i);
    if (low !== high && !(low >= 65 && low <= 90 && low + 32 === high)) return false; // fold ONLY ASCII uppercase letters, exactly eq_ignore_ascii_case
  }
  return true;
}

/** The decode-only `deserialize_with` VALUE validators pinned in Rust, as
 * `[fact value, validator, error label]` (round C4j2, task #2140). */
const PINNED_VALUE_VALIDATORS: Readonly<Record<string, { readonly check: (value: string) => boolean; readonly label: string }>> = {
  deserialize_fts_tokenizer: { check: validFtsTokenizer, label: 'fts_tokenizer' },
  deserialize_vector_metric: { check: validVectorMetric, label: 'vector_metric' },
  deserialize_vector_quantization: { check: validVectorQuantization, label: 'vector_quantization' },
};

/** Read one field value: an option may be nil (`null`), a required member may not.
 * Exported for the NEWTYPE-variant payload engine of `./nested.ts` (round
 * C4c-1): a newtype variant's `{id: payload}` payload is exactly one such
 * field value. */
export function readFieldValue(
  reader: StrictReader,
  field: RootStructField,
  codec: SliceCodec | undefined,
  depth: number,
  /** Lane #2618: the EXPLICIT tolerance of the enclosing frame, defaulted
   * to the reader's reply scope; handed to the slice codec. */
  tolerant?: boolean,
): unknown {
  if (field.option && reader.peekByte() === NIL) {
    // Round C4j2 (task #2140): the `deserialize_aggregate_input` member
    // (`SelectItem.aggregate.input` / `SelectItem.aggregate_fn.input`,
    // `read/core/select.rs` 12-15) does NOT deserialize an `Option` — it
    // forwards the slot to `FilterValue::deserialize` and wraps it in
    // `Some` (`select_item_tests.rs` 7-12). A BARE MessagePack nil in the
    // slot is therefore not the `None` of an option: `FilterValue`'s
    // externally tagged enum visitor refuses the scalar and the oracle
    // pins `StrictIdsError::InvalidShape`
    // (`select_item_aggregate_input_nil_is_the_unit_index_not_a_bare_nil`,
    // select_item_tests.rs 594-617: the NUMERIC null of `FilterValue` is
    // the unit index `00`, never `c0`). Every OTHER option member keeps the
    // normal nil semantics below.
    for (const fact of field.serde) {
      if (fact[0] === 'deserialize_with' && fact[1] === 'deserialize_aggregate_input') {
        throw new WireStrictError('invalid-shape', `${field.wire}: bare nil is not a FilterValue aggregate input`);
      }
    }
    reader.readNil();
    return null;
  }
  // Round numeric-fkts20: the pinned literal-dval operand slot decodes
  // through the `DVal` tree reader (see `ridesLiteralDvals`), never the
  // string-keyed `QueryValue` adapter.
  if (ridesLiteralDvals(field)) {
    if (field.vec === true) {
      const count = reader.readArrayHeader();
      const items: unknown[] = [];
      for (let i = 0; i < count; i += 1) items.push(readDVal(reader, field.wire));
      return items;
    }
    return readDVal(reader, field.wire);
  }
  const value = readBaseValue(reader, field, codec, depth, tolerant);
  // The shared reader narrows every safe-range terminal integer exactly like
  // `readTerminalValue` (`normalizeInt`, `root/common.ts`); larger values stay `bigint`.
  if ((field.type === 'u64' || field.type === 'i64') && typeof value === 'bigint') return normalizeInt(value);
  // Round C4j2 decode-time parity: the pinned decode-only VALUE validators
  // (`deserialize_fts_tokenizer` — `create_index_op_rejects_unknown_tokenizer`,
  // oracle lines 269-282, `valid_fts_tokenizer` index_ops.rs 98-146;
  // `deserialize_vector_metric`/`deserialize_vector_quantization`,
  // index_ops.rs 163-197) reject an unknown present string with the `decode`
  // class. Nil (the `None`) was returned above, so only the present string
  // form is validated; serialization has no validator (the Rust encoder
  // accepts any string), so the write side stays permissive.
  for (const fact of field.serde) {
    if (fact[0] !== 'deserialize_with') continue;
    const validator = PINNED_VALUE_VALIDATORS[fact[1] ?? ''];
    if (validator === undefined) continue;
    if (typeof value === 'string' && !validator.check(value)) {
      throw new WireStrictError('decode', `${validator.label}: unknown value '${value}'`);
    }
  }
  return value;
}

/** Per-member read override that replaces `readFieldValue` for the named
 * wire member; routes numeric-grammar overrides (see `./nested.ts`). */
export type StructMemberReadOverride = (reader: StrictReader, field: RootStructField) => unknown;
/** Per-member write override that replaces `writeBaseValue` for the named
 * wire member; routes numeric-grammar overrides (see `./nested.ts`). */
export type StructMemberWriteOverride = (writer: WireWriter, field: RootStructField, raw: unknown) => void;

export function readStructPayload(
  reader: StrictReader,
  fields: readonly RootStructField[],
  codec?: SliceCodec,
  depth = SLICE_DEPTH_BUDGET,
  denyUnknownFields = false,
  what = 'struct',
  /** Per-member read overrides keyed by wire name; routes numeric-grammar
   * overrides (see `./nested.ts`). */
  memberOverrides?: Readonly<Record<string, StructMemberReadOverride>>,
  /** Lane #2618: the EXPLICIT tolerance of the enclosing frame, winning over
   * the reader's reply scope; defaulted to the reader's scope. */
  tolerant?: boolean,
): Record<string, unknown> {
  const permissive = tolerant ?? reader.tolerant;
  let count: number;
  try {
    count = reader.readStructHeader();
  } catch (error) {
    // Rust parity: where the decoder expects the keyed struct map and finds a
    // SCALAR (any marker that is neither a map nor a positional array), the
    // mismatch is a `decode` error, NOT `invalid-shape`. The positional-array
    // case keeps its own `positional-struct` class (`readStructHeader` raises
    // it before this conversion applies), so it passes through untouched.
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', 'wire struct must be a keyed map, not a scalar');
    }
    throw error;
  }
  const seen = new Set<number | bigint>();
  const values = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    // Rust StrictIds rejects duplicate member ids before skipping unknowns.
    // Like serde's `duplicate_field`, this is a `decode` error.
    if (seen.has(key)) {
      throw new WireStrictError('decode', `duplicate struct field index ${key}`);
    }
    seen.add(key);
    // Rust parity: a derived struct without `deny_unknown_fields` ignores an
    // unsigned member no field owns (its value is still fully parsed).
    const field = typeof key === 'number' ? fields.find((candidate) => candidate.index === key) : undefined;
    if (typeof key !== 'number' || field === undefined) {
      if (denyUnknownFields && !permissive) {
        throw new WireStrictError('decode', `struct denies the unknown member index ${String(key)}`);
      }
      // The skip bound is the TOTAL physical ledger (every enclosing
      // container charges `MAX_RAW_WIRE_DEPTH`), independent of the
      // generated slice graph `depth` budget — the skipped containers of a
      // reply's unknown success member never charge the graph budget.
      reader.skipUnknownValue(what);
      continue;
    }
    const override = memberOverrides?.[field.wire];
    const value = override !== undefined ? override(reader, field) : readFieldValue(reader, field, codec, depth, permissive);
    values.set(key, value);
  }
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    if (!seen.has(field.index)) {
      // serde's derive resolves an ABSENT member through `missing_field`,
      // which succeeds for `Option<T>` (decoded here as `null`) and for a
      // member with a pinned Rust `default` (`dv`); anything else is
      // `missing field` — a `decode` error. A DOUBLE-OPTION member (round
      // grammar) leaves the named-form key ABSENT for the outer `None` so
      // the three wire states stay distinguishable (no `dv` is emitted for
      // it; buffer_config_tests.rs PATCH_EMPTY line 184).
      if (field.dv !== undefined) {
        out[field.wire] = defaultValue(field);
        continue;
      }
      if (field.option) {
        if (field.double === true) continue;
        out[field.wire] = null;
        continue;
      }
      throw new WireStrictError('decode', `missing struct field "${field.wire}" at index ${field.index}`);
    }
    out[field.wire] = values.get(field.index);
  }
  return out;
}

/** The `skip_serializing_if` predicate of a member, pinned byte for byte:
 * `Option::is_none`, `is_false` (`!*b`, db_ops.rs), `Vec::is_empty` and
 * `FkAction::is_no_action` (fk_action.rs). Without a fact the member is
 * always written (a plain `Option` `None` as nil). A DOUBLE-OPTION member
 * (round grammar) skips ONLY the absent key (raw `undefined` — the outer
 * `None`, a member hole); a present `null` is `Some(None)` and is WRITTEN
 * as nil (buffer_config_tests.rs PATCH_TTL_NULL line 187). */
function skippedMember(field: RootStructField, raw: unknown): boolean {
  if (field.double === true) {
    return raw === undefined;
  }
  for (const fact of field.serde) {
    if (fact[0] !== 'skip_serializing_if') continue;
    const predicate = fact[1];
    if (predicate === 'Option::is_none') {
      return raw === null || raw === undefined;
    }
    if (predicate === 'is_false') {
      return raw === false;
    }
    // Round C4j2 (task #2140): the EXACT path-qualified `is_false` alias on
    // the `ConstraintsDto` auto_now/auto_now_add members
    // (`crate::admin::types::schema_ops::is_false`, pinned by
    // constraints_dto_wire_tests.rs 61-64 + DEFAULT line 100): the rule is
    // byte for byte the bare `is_false` one — the member is omitted iff the
    // raw value is `false`. The qualified path must match EXACTLY; any other
    // qualified predicate stays unpinned (the TypeError below).
    if (predicate === 'crate::admin::types::schema_ops::is_false') {
      return raw === false;
    }
    if (predicate === 'Vec::is_empty') {
      return Array.isArray(raw) && raw.length === 0;
    }
    if (predicate === 'FkAction::is_no_action') {
      return raw === 'no_action';
    }
    // Round C4k remainder: the three read-chain predicates, pinned by the
    // ReadQuery/QueryResult goldens (`read_query_tests.rs` 21-432,
    // `query_result.rs` 131-207). All three are value checks:
    // `Pagination::is_none` skips the `#[default] None` unit variant (its
    // named form is the bare wire string `'None'`), `Temporal::is_latest`
    // skips the `#[default] Latest` unit variant (`'latest'`), and
    // `std::ops::Not::not` (`QueryResult.skipped`, `!*b`) skips a `false`
    // bool exactly like `is_false`. Any other predicate stays unpinned (the
    // TypeError below).
    if (predicate === 'Pagination::is_none') {
      return raw === 'None';
    }
    if (predicate === 'Temporal::is_latest') {
      return raw === 'latest';
    }
    if (predicate === 'std::ops::Not::not') {
      return raw === false;
    }
    throw new TypeError(`struct field "${field.wire}" has an unpinned skip_serializing_if predicate`);
  }
  return false;
}

/** The unwrapped base value of one member (slice codec or terminal). Exported
 * for the NEWTYPE-variant payload engine of `./nested.ts` (round C4c-1). */
export function writeBaseValue(writer: WireWriter, field: RootStructField, raw: unknown, codec: SliceCodec | undefined, depth: number): void {
  // Round numeric-fkts20: the pinned literal-dval operand slot writes through
  // the canonical `DVal` writer (see `ridesLiteralDvals`). An `Option` None is
  // already handled by `writeStructPayload` (the nil), so `raw` here is the
  // present `Vec<DVal>` array.
  if (ridesLiteralDvals(field)) {
    if (!Array.isArray(raw)) {
      throw new TypeError(`struct field "${field.wire}" requires an array of DVal literals`);
    }
    writer.writeArrayHeader(raw.length);
    for (const item of raw) writeDVal(writer, item, field.wire);
    return;
  }
  if (codec !== undefined && codec.owns(field.type)) {
    if (field.vec === true) {
      if (!Array.isArray(raw)) {
        throw new TypeError(`struct field "${field.wire}" requires an array of ${field.type}`);
      }
      writer.writeArrayHeader(raw.length);
      for (const item of raw) {
        codec.write(writer, field.type, item, depth);
      }
      return;
    }
    codec.write(writer, field.type, raw, depth);
    return;
  }
  if (field.vec === true) {
    if (!Array.isArray(raw)) {
      throw new TypeError(`struct field "${field.wire}" requires an array`);
    }
    writer.writeArrayHeader(raw.length);
    for (const item of raw) {
      writeTerminalValue(writer, { ...field, vec: undefined }, item);
    }
    return;
  }
  writeTerminalValue(writer, field, raw);
}

export function writeStructPayload(
  writer: WireWriter,
  fields: readonly RootStructField[],
  value: Record<string, unknown>,
  codec?: SliceCodec,
  depth = Number.MAX_SAFE_INTEGER,
  /** Per-member write overrides keyed by wire name; routes numeric-grammar
   * overrides (see `./nested.ts`). */
  memberOverrides?: Readonly<Record<string, StructMemberWriteOverride>>,
  /** Root-specific member omission rule for hand-written serializer behavior. */
  skipMemberOverride?: (field: RootStructField, raw: unknown) => boolean,
): void {
  const declared = new Set(fields.map((field) => field.wire));
  for (const key of Object.keys(value)) {
    if (!declared.has(key)) {
      throw new WireStrictError('invalid-shape', `named-form value has undeclared struct field "${key}"`);
    }
  }
  // The Rust payload struct serializes every member EXCEPT the ones its
  // `skip_serializing_if` fires on; a skipped member is omitted, never nil
  // (indexed_keys.rs writes the map header eagerly, so the written count is
  // the number of entries actually emitted).
  const entries: { field: RootStructField; raw: unknown }[] = [];
  for (const field of fields) {
    const present = field.wire in value;
    let raw = value[field.wire];
    if (!present) {
      if (field.dv !== undefined) {
        raw = defaultValue(field);
      } else if (field.option) {
        raw = undefined;
      } else {
        throw new WireStrictError('invalid-shape', `named-form value is missing struct field "${field.wire}"`);
      }
    }
    if (skippedMember(field, raw) || skipMemberOverride?.(field, raw) === true) {
      continue;
    }
    entries.push({ field, raw });
  }
  writer.writeMapHeader(entries.length);
  for (const { field, raw } of entries) {
    writer.writeUnsigned(field.index);
    // Only an `Option<T>` member explicitly null/undefined (or absent, in
    // the no-`dv` case above) is `None` and serializes as nil; a required
    // member with null/undefined flows to its typed writer and is rejected.
    if (field.option && (raw === null || raw === undefined)) {
      writer.writeNil();
      continue;
    }
    const override = memberOverrides?.[field.wire];
    if (override !== undefined) {
      override(writer, field, raw);
    } else {
      writeBaseValue(writer, field, raw, codec, depth);
    }
  }
}

/** Build the payload readers of a root from its generated field tables. */
export function payloadReadersFromTables(
  tables: RootPayloadFieldTables,
  codec?: SliceCodec,
  depth = SLICE_DEPTH_BUDGET,
  /** Lane #2618: establish the reader's SUCCESS-REPLY scope for the root
   * reply payloads (DbResponse); nested reads inherit it from the reader. */
  replyScope = false,
): RootPayloadReaders {
  const readers: Record<string, RootPayloadReader> = {};
  for (const [wire, fields] of Object.entries(tables)) {
    readers[wire] = (reader: StrictReader) =>
      replyScope
        ? reader.inReplyScope((r) => readStructPayload(r, fields, codec, depth, false, wire))
        : readStructPayload(reader, fields, codec, depth, false, wire);
  }
  return readers;
}

/** Root-specific omission policy; only DbResponse passes these named slots. */
export type RootSkipNoneMembers = ReadonlySet<string>;

/** Build the payload encoders of a root from its generated field tables. */
export function payloadEncodersFromTables(
  tables: RootPayloadFieldTables,
  codec?: SliceCodec,
  depth?: number,
  /** Closed root-specific `None` omissions keyed as `variant.member`. */
  skipNoneMembers: RootSkipNoneMembers = new Set(),
): RootPayloadEncoders {
  const encoders: Record<string, RootPayloadEncoder> = {};
  for (const [wire, fields] of Object.entries(tables)) {
    const skipNone = (field: RootStructField, raw: unknown): boolean =>
      skipNoneMembers.has(`${wire}.${field.wire}`) && (raw === null || raw === undefined);
    encoders[wire] = (writer: WireWriter, value: Record<string, unknown>) =>
      writeStructPayload(writer, fields, value, codec, depth, undefined, skipNone);
  }
  return encoders;
}

/**
 * The payload readers of a root's seeded NEWTYPE-over-slice-enum variants
 * (round C4d, `DB_REQUEST_PAYLOAD_ENUMS`): the variant payload IS the slice
 * enum value — the one-entry root map is `{root_id: <enum bytes>}`, with NO
 * synthetic member wrapper — and its named form is the enum's
 * `{ variant, ...members }` discriminated object, exactly what
 * `readSliceValue`/`writeSliceValue` produce for an externally tagged enum.
 */
export function payloadEnumReadersFromTables(
  tables: Readonly<Record<string, string>>,
  codec: SliceCodec,
  depth = SLICE_DEPTH_BUDGET,
  /** Lane #2618: see `payloadReadersFromTables`. */
  replyScope = false,
): RootPayloadReaders {
  const readers: Record<string, RootPayloadReader> = {};
  for (const [wire, type] of Object.entries(tables)) {
    readers[wire] = (reader: StrictReader) =>
      (replyScope
        ? reader.inReplyScope((r) => codec.read(r, type, depth))
        : codec.read(reader, type, depth)) as Record<string, unknown>;
  }
  return readers;
}

/** The payload encoders of the seeded NEWTYPE-over-slice-enum variants
 * (round C4d): the named-form value (minus the root tag) is the enum's
 * discriminated object, written through the slice codec. */
export function payloadEnumEncodersFromTables(
  tables: Readonly<Record<string, string>>,
  codec: SliceCodec,
  depth?: number,
): RootPayloadEncoders {
  const encoders: Record<string, RootPayloadEncoder> = {};
  for (const [wire, type] of Object.entries(tables)) {
    encoders[wire] = (writer: WireWriter, value: Record<string, unknown>) =>
      codec.write(writer, type, value, depth ?? Number.MAX_SAFE_INTEGER);
  }
  return encoders;
}

