/**
 * Canonical field-rule encoding for the schema-migration canonical format v1
 * — TypeScript mirror of `encode_rule` in
 * `crates/query/shamir-query-types/src/admin/types/schema_migration/canonical/ddl.rs`.
 *
 * Field order inside a rule is FIXED (mirrors the Rust destructuring of
 * `FieldRuleDto { path, r#type, constraints }` where `constraints` is
 * serde-flattened):
 *   `path` (count || str*, each segment verified against the repo's pinned
 *   dictionary), `type`, then in order: required, nullable, unsigned, min,
 *   max, len, max_len, min_len, one_of, default, array_of, format,
 *   foreign_key, unique, auto_now, auto_now_add — every constraint optional
 *   (`0`, or `1 || value`), `auto_now`/`auto_now_add` plain booleans.
 *
 * Refusals mirror the Rust narrow admission exactly: `one_of`, `scalar` +
 * `compare`, `foreign_key` + `unique`, and non-literal `default` values are
 * NOT admitted into the canonical encoding and refuse closed.
 *
 * The `before_field_ids` form (Rust `canonical/legacy.rs`) only recognises a
 * migration the journal recorded then: it encodes `one_of`, `foreign_key` and
 * `unique`, and tags `default` literals the older way.
 *
 * `min` / `max` use the migration widened bound ({@link MigrationNumBound}):
 * a plain safe-integer `number` or `bigint` is `NumDto::Int(i64)` (tag byte
 * `0`), a {@link MigrationFloat} instance is `NumDto::F64` bit-exact
 * (including `1.0` / `-0.0`) with tag byte `1` — the tag distinguishes
 * `2` from `2.0` whose canonical bytes differ.
 *
 * PLATFORM-AGNOSTIC.
 */

import type {
  MigrationFieldRuleDto,
  MigrationNumBound,
} from '../../../../types/schema/migration-body.js';
import type { FkAction } from '../../../../types/schema/ddl.js';
import { MigrationFloat } from '../model/float.js';
import { CanonicalEncodeError, Encoder } from './encoder.js';
import { encodePinnedPath, type MigrationDictionaries } from './dictionary.js';
import { BEFORE_FIELD_IDS_TAGS, encodeDefaultValue, encodeQueryValue } from './values.js';

/** Which encoding of a schema rule enters the bytes. */
export type RuleForm = 'current' | 'before_field_ids';

/** `rules = count || rule*` (authored order preserved). */
export function encodeRules(
  e: Encoder,
  rules: readonly MigrationFieldRuleDto[],
  repo: string | undefined,
  dictionaries: MigrationDictionaries,
  form: RuleForm = 'current',
): void {
  e.count(rules.length);
  for (const rule of rules) encodeRule(e, rule, repo, dictionaries, form);
}

/** One `FieldRuleDto` in the exact canonical field order. */
export function encodeRule(
  e: Encoder,
  rule: MigrationFieldRuleDto,
  repo: string | undefined,
  dictionaries: MigrationDictionaries,
  form: RuleForm = 'current',
): void {
  const older = form === 'before_field_ids';
  encodePinnedPath(e, rule.path, repo, dictionaries);
  e.str(rule.type);
  optBool(e, rule.required);
  optBool(e, rule.nullable);
  optBool(e, rule.unsigned);
  optNum(e, rule.min);
  optNum(e, rule.max);
  optU64(e, rule.len);
  optU64(e, rule.max_len);
  optU64(e, rule.min_len);
  if (rule.one_of === undefined) {
    e.u8(0);
  } else if (older) {
    e.u8(1);
    e.count(rule.one_of.length);
    for (const value of rule.one_of) encodeQueryValue(e, value);
  } else {
    throw new CanonicalEncodeError('one_of is not admitted in the canonical encoding');
  }
  if (rule.default !== undefined) {
    e.u8(1);
    encodeDefaultValue(e, rule.default, 0, older ? BEFORE_FIELD_IDS_TAGS : undefined);
  } else {
    e.u8(0);
  }
  e.opt(rule.array_of, (v) => e.str(v));
  e.opt(rule.format, (v) => e.str(v));
  if (rule.scalar !== undefined || rule.compare !== undefined) {
    throw new CanonicalEncodeError(
      'scalar and compare constraints are not admitted in the canonical encoding',
    );
  }
  if (!older && (rule.foreign_key !== undefined || rule.unique !== undefined)) {
    throw new CanonicalEncodeError(
      'foreign_key and unique constraints are not admitted in the canonical encoding',
    );
  }
  const key = rule.foreign_key;
  if (key === undefined) {
    e.u8(0);
  } else {
    e.u8(1);
    e.str(key.ref_table);
    e.str(dictionaries.forRepo(repo ?? 'main').requireSpelling(key.ref_field));
    e.u8(fkActionByte(key.on_delete));
    e.u8(fkActionByte(key.on_update));
  }
  optBool(e, rule.unique);
  e.bool(rule.auto_now === true);
  e.bool(rule.auto_now_add === true);
}

/** `FkAction` tag bytes; a missing action is the serde default `no_action`. */
function fkActionByte(action: FkAction | undefined): number {
  switch (action) {
    case undefined:
    case 'no_action':
      return 0;
    case 'restrict':
      return 1;
    case 'cascade':
      return 2;
    case 'set_null':
      return 3;
    default: {
      const exhaustive: never = action;
      throw new CanonicalEncodeError(`unknown FK action: ${String(exhaustive)}`);
    }
  }
}

/**
 * Optional boolean: `1 || bool` when the key is present (even `false`),
 * `0` when absent — Rust encodes `Some(false)` and `None` differently.
 */
function optBool(e: Encoder, value: boolean | undefined): void {
  if (value !== undefined) {
    e.u8(1);
    e.bool(value);
  } else {
    e.u8(0);
  }
}

/** Optional u64 (`number | bigint` per the package u64 convention). */
function optU64(e: Encoder, value: number | bigint | undefined): void {
  if (value !== undefined) {
    e.u8(1);
    e.u64(value);
  } else {
    e.u8(0);
  }
}

/**
 * Optional numeric bound, mirroring `encode_num` (ddl.rs 436-456): the
 * optional-presence byte (`1` when present) precedes the variant tag —
 * `0` + i64 for `NumDto::Int`, `1` + bit-exact f64 for `NumDto::F64`.
 *
 * A plain safe-integer `number` is `Int`; a finite fractional `number` is
 * encoded bit-exactly as `F64` (the wire framing leaves a fractional msgpack
 * number as f64); any integer-but-unsafe or non-finite `number` must be
 * wrapped in a {@link MigrationFloat} (`F64`, bit-exact, preserving `-0.0`).
 */
function optNum(e: Encoder, value: MigrationNumBound | undefined): void {
  if (value === undefined) {
    e.u8(0);
    return;
  }
  if (value instanceof MigrationFloat) {
    if (!Number.isFinite(value.value)) {
      throw new CanonicalEncodeError('non-finite number');
    }
    e.u8(1);
    e.u8(1);
    e.f64Bits(value.value);
    return;
  }
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) {
      throw new CanonicalEncodeError('non-finite number');
    }
    if (Number.isSafeInteger(value)) {
      e.u8(1);
      e.u8(0);
      e.i64(value);
      return;
    }
    // A finite fractional number is framed as msgpack F64 on the wire —
    // encode it bit-exactly as `NumDto::F64`.
    e.u8(1);
    e.u8(1);
    e.f64Bits(value);
    return;
  }
  e.u8(1);
  e.u8(0);
  e.i64(value);
}
