/**
 * The `DurabilityOverride` adapter (round C4c-2 item 3): the plain derived
 * serde of
 * `crates/query/shamir-query-types/src/durability/durability_override.rs`
 * (declaration lines 56-79), pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * ddl_side/repo_repl_source_tests/repo_ops_tests.rs` lines 54-81 and
 * 230-302.
 *
 * Wire rule (declaration-index keyed map, `deny_unknown_fields`):
 * - the value is a MessagePack map whose keys are the declaration-index
 *   member ids `0=wal_commit, 1=wal_retention_max_bytes,
 *   2=on_wal_retention_exceeded, 3=replication_serve,
 *   4=changelog_retention_max_age_secs, 5=changelog_retention_max_bytes`;
 *   4 and 5 use the same u64 wire as member 1 and, unlike 0..3, are absent
 *   from the decoded value when not on the wire;
 * - each `None` field is SKIPPED on encode (`skip_serializing_if =
 *   "Option::is_none"`, durability_override.rs lines 60-77) and the map
 *   header counts only the entries actually emitted (oracle recount of
 *   `ALTER_DURABILITY_U64_MAX` lines 72-81: one emitted id);
 * - the three nested enums are plain derived `snake_case` unit enums, i.e.
 *   the bare unsigned declaration index in the generated `SLICE_ENUMS`
 *   order: WalCommitTier 0=buffered/1=synced, RetentionOverflow
 *   0=refuse_writes/1=declare_gap, ReplicationServe 0=durable/
 *   1=completed_reseed (oracle lines 16-18, bytes `00 01 / 02 01 / 03 01`
 *   of `CREATE_DURABILITY_FULL` lines 59-67); an out-of-range or negative
 *   index is the Rust decoder's `decode` class (the C3 rule of
 *   `root/nested.ts` lines 130-139);
 * - `wal_retention_max_bytes` goes through `nonzero_u64_wire`
 *   (durability_override.rs lines 14-47): a DECIMAL STRING on encode
 *   (`serialize_some` of the digits, oracle line 64: `a4 "1024"`), and on
 *   decode either that string (parsed as u64) or an integer. The untagged
 *   `Number(u64)` arm routes through serde's `deserialize_u64`, whose u64
 *   visitor accepts every NONNEGATIVE integer marker (unsigned widths, and
 *   signed widths whose value is >= 0); negative signed markers are rejected.
 *   Zero and non-parsing strings are the `custom("value must be nonzero")`
 *   / `custom(parse error)` errors, i.e. the `decode` class (lines 39-45).
 *
 * - each member is a Rust `Option` and `Option::<Wire>::deserialize`
 *   (durability_override.rs lines 28-46 route retention through the same
 *   helper) accepts MessagePack nil as `None`: an explicit `c0` for ANY of
 *   the four member ids decodes as `null` exactly like an absent entry;
 *
 * Rejections (only the classes the Rust paths and the oracle establish):
 * - an undeclared member id (e.g. `{9: nil}`, oracle lines 247-250, or
 *   `{4: nil}`, oracle line 287) — plain derived serde
 *   `deny_unknown_fields` → `decode` (`entry.rs:47-59`);
 * - a duplicate member id (serde's "duplicate field" error, also `decode`);
 * - a scalar or truncated map, a wrong member value type (an explicit nil
 *   is NOT one of these: it is the valid `None` above), an unparsable or
 *   zero retention value — `decode`;
 * - a positional array where the struct map is expected keeps the strict
 *   decoder's `positional-struct` class (oracle lines 258-262).
 *
 * Named-form TS value: `{ wal_commit, wal_retention_max_bytes,
 * on_wal_retention_exceeded, replication_serve }` with the snapshot wire
 * variant strings for the enums and the retention budget as a positive
 * `bigint` (u64 range; the u64::MAX extreme is oracle line 75-81). Decode
 * explicitly provides ALL FOUR fields: each absent Rust `None` Option is
 * `null` (matching the generic `readStructPayload` representation of a
 * missing Option, `root/payload.ts` lines 132-150), while the encoder still
 * omits every `None` (null or absent) field.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { skipUnknownMember, type StrictReader } from '../../../primitives/reader.js';
import { SLICE_ENUMS } from '../../../ids/generated/nested.gen.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';

/** The declaration-order variant tables of the three nested enums. */
const WAL_COMMIT_TIERS: readonly string[] = SLICE_ENUMS['WalCommitTier']!;
const RETENTION_OVERFLOWS: readonly string[] = SLICE_ENUMS['RetentionOverflow']!;
const REPLICATION_SERVES: readonly string[] = SLICE_ENUMS['ReplicationServe']!;

/** The member count the generated `SLICE_ADAPTERS` row pins (`members: 6`). */
const MEMBER_COUNT = 6;

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/**
 * One plain unit enum or a `nonzero_u64_wire` value at a member value site.
 * EVERY member is a Rust `Option`, and `Option::<Wire>::deserialize` accepts
 * MessagePack nil as `None` (the enum/retention values ride inside the
 * helper's `Option` wrapper), so an explicit `c0` sets the field to `null`
 * — the same representation as an absent entry — while any other marker is
 * dispatched to the concrete reader.
 */
function readOptionMember<T extends string | bigint>(reader: StrictReader, readSome: () => T): T | null {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return null;
  }
  return readSome();
}

function readUnitEnum(reader: StrictReader, typeName: string, variants: readonly string[]): string {
  const index = reader.readU64();
  if (index < 0n || index >= BigInt(variants.length)) {
    throw new WireStrictError('decode', `${typeName} variant index ${index} outside the declaration order`);
  }
  return variants[Number(index)]!;
}

function writeUnitEnum(writer: WireWriter, typeName: string, variants: readonly string[], value: unknown): void {
  if (typeof value !== 'string' || !variants.includes(value)) {
    throw new TypeError(`${typeName} requires one of the wire variant names ${JSON.stringify(variants)}`);
  }
  writer.writeUnsigned(variants.indexOf(value));
}

/**
 * `nonzero_u64_wire` decode (durability_override.rs lines 28-46): the
 * untagged `Decimal(String) | Number(u64)` wire — a decimal string parsed
 * as u64, or an integer — either of which must be NONZERO.
 *
 * - The `Decimal(String)` arm is Rust `str.parse::<u64>()` (line 39), whose
 *   contract accepts an optional leading `+` and leading zeros, and rejects
 *   the empty string, whitespace, a lone sign, a `-` sign, and anything
 *   above `u64::MAX` (overflow) — all `D::Error::custom`, i.e. `decode`.
 * - The `Number(u64)` arm (line 35) deserializes via serde's u64 visitor,
 *   which accepts any NONNEGATIVE integer marker (unsigned widths, and
 *   signed widths whose value is >= 0); a negative signed marker or a
 *   non-integer type is a serde error, i.e. `decode`.
 */
function readRetention(reader: StrictReader): bigint {
  const marker = reader.peekByte();
  if (marker === undefined) {
    throw new WireStrictError('decode', 'DurabilityOverride: MessagePack input ended early');
  }
  let raw: bigint;
  // str8/str16/str32 accepted too: the oracle decimal strings ride str8
  // (`a4 "1024"` is fixstr, but the u64::MAX extreme is `b4 + 20 digits`,
  // oracle lines 64 and 79).
  if ((marker >= 0xa0 && marker <= 0xbf) || marker === 0xd9 || marker === 0xda || marker === 0xdb) {
    const text = reader.readStr();
    try {
      // Rust `str.parse::<u64>()` (line 39): optional leading `+`, leading
      // zeros allowed; whitespace, empty, sign-only and `-` all fail parse.
      // The `text.trim() === text` guard rejects a TRAILING line terminator:
      // JS regex `$` matches before a final `\n` (so `/^\+?[0-9]+$/.test('1\n')`
      // passes) and `BigInt` itself ignores surrounding whitespace, whereas
      // Rust `parse` requires an exact full-string match.
      if (text.trim() !== text || !/^\+?[0-9]+$/.test(text)) {
        throw new RangeError('not a u64 decimal string');
      }
      raw = BigInt(text);
    } catch {
      throw new WireStrictError('decode', `DurabilityOverride: wal_retention_max_bytes "${text}" is not a u64 decimal string`);
    }
  } else if ((marker >= 0xe0 || (marker >= 0xd0 && marker <= 0xd3))) {
    // Signed integer marker: serde's u64 visitor accepts a NONNEGATIVE value
    // (deserialize_u64 forwards visit_i64 when the value fits), a negative
    // one is a serde error. Both are the `decode` class on rejection.
    const signed = reader.readI64();
    if (signed < 0n) {
      throw new WireStrictError('decode', `DurabilityOverride: wal_retention_max_bytes rejects the negative integer ${signed}`);
    }
    raw = signed;
  } else {
    raw = reader.readU64();
  }
  if (raw <= 0n || raw > U64_MAX) {
    throw new WireStrictError('decode', 'DurabilityOverride: wal_retention_max_bytes must be nonzero and fit u64');
  }
  return raw;
}

/**
 * `nonzero_u64_wire` encode (lines 18-26): the digits as a decimal STRING,
 * always via `serialize_some` (never a numeric width).
 */
function writeRetention(writer: WireWriter, value: unknown): void {
  if (typeof value !== 'bigint' && typeof value !== 'number') {
    throw new TypeError('DurabilityOverride wal_retention_max_bytes requires a positive integer (bigint or number)');
  }
  if (typeof value === 'number' && (!Number.isSafeInteger(value) || value <= 0)) {
    throw new TypeError('DurabilityOverride wal_retention_max_bytes requires a positive safe integer');
  }
  const raw = BigInt(value);
  if (raw <= 0n || raw > U64_MAX) {
    throw new TypeError('DurabilityOverride wal_retention_max_bytes must be nonzero and fit u64');
  }
  writer.writeStr(raw.toString(10));
}

/**
 * The named-form TS value of one adapter frame. After a decode all four keys
 * are present; `null` is the Rust `None`.
 */
interface DurabilityOverrideValue {
  wal_commit?: string | null;
  wal_retention_max_bytes?: bigint | null;
  on_wal_retention_exceeded?: string | null;
  replication_serve?: string | null;
  changelog_retention_max_age_secs?: bigint | null;
  changelog_retention_max_bytes?: bigint | null;
}

/**
 * `Option::is_none` on the named-form side: absent and null are both None
 * (both are OMITTED on encode).
 */
function isNone(raw: unknown): boolean {
  return raw === null || raw === undefined;
}

export const DURABILITY_OVERRIDE_ADAPTER: WireDictAdapter = {
  typeName: 'DurabilityOverride',

  read(reader, budget, tolerant = reader.tolerant) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'DurabilityOverride: nested slice depth budget exceeded');
    }
    // The struct site header (`entry.rs` struct path): a map yields its entry
    // count, a positional array keeps the `positional-struct` class,
    // truncation stays `decode`, and a scalar falls through to rmp-serde's
    // struct decode — the `decode` class (`StrictIds::deserialize_struct`
    // only special-cases positional arrays, `strict_ids.rs:91-110`), so the
    // header reader's `invalid-shape` is remapped like `readStructPayload`.
    let count: number;
    try {
      count = reader.readStructHeader();
    } catch (error) {
      if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
        throw new WireStrictError('decode', 'DurabilityOverride: wire struct must be a keyed map, not a scalar');
      }
      throw error;
    }
    // Every Rust `Option` member starts at its default `None`; a missing
    // entry stays `null` (the generic `readStructPayload` convention).
    const value: DurabilityOverrideValue = {
      wal_commit: null,
      wal_retention_max_bytes: null,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    };
    const seen: boolean[] = [false, false, false, false, false, false];
    const seenUnknown = new Set<number | bigint>();
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('DurabilityOverride member id');
      if (typeof id !== 'number' || id >= MEMBER_COUNT) {
        // `deny_unknown_fields` (lines 54-58): strict decode fully parses
        // the value first, then rejects with the `decode` class (oracle
        // lines 247-250, 287). Lane #2618: inside a SUCCESS reply (the
        // operator status' `effective`/`stored`) the unknown member is
        // SKIPPED with its whole value instead — the skip bound is the
        // TOTAL physical ledger (every enclosing container charges
        // MAX_RAW_WIRE_DEPTH), independent of the graph budget, and a
        // repeated id stays the `decode` class.
        if (!tolerant) {
          reader.skipUnknownValue('DurabilityOverride unknown member');
          throw new WireStrictError('decode', `DurabilityOverride: unknown member id ${id}`);
        }
        // Lane #2618: a reply skips the unknown member; its repeat refuses.
        skipUnknownMember(reader, id, 'DurabilityOverride unknown member', seenUnknown);
        continue;
      }
      if (seen[id]!) {
        throw new WireStrictError('decode', `DurabilityOverride: duplicate member id ${id}`);
      }
      seen[id] = true;
      switch (id) {
        case 0:
          value.wal_commit = readOptionMember(reader, () =>
            readUnitEnum(reader, 'WalCommitTier', WAL_COMMIT_TIERS),
          );
          break;
        case 1:
          value.wal_retention_max_bytes = readOptionMember(reader, () => readRetention(reader));
          break;
        case 2:
          value.on_wal_retention_exceeded = readOptionMember(reader, () =>
            readUnitEnum(reader, 'RetentionOverflow', RETENTION_OVERFLOWS),
          );
          break;
        case 3:
          value.replication_serve = readOptionMember(reader, () =>
            readUnitEnum(reader, 'ReplicationServe', REPLICATION_SERVES),
          );
          break;
        case 4:
          value.changelog_retention_max_age_secs = readOptionMember(reader, () => readRetention(reader));
          break;
        default:
          value.changelog_retention_max_bytes = readOptionMember(reader, () => readRetention(reader));
          break;
      }
    }
    return value;
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'DurabilityOverride: nested slice depth budget exceeded');
    }
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('DurabilityOverride requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (
        key !== 'wal_commit' &&
        key !== 'wal_retention_max_bytes' &&
        key !== 'on_wal_retention_exceeded' &&
        key !== 'replication_serve' &&
        key !== 'changelog_retention_max_age_secs' &&
        key !== 'changelog_retention_max_bytes'
      ) {
        throw new TypeError(`DurabilityOverride named-form value has undeclared field "${key}"`);
      }
    }
    // `skip_serializing_if = "Option::is_none"`: only the SOME fields are
    // emitted (null and absent are both None), and the map header counts
    // exactly those entries.
    const walCommit = record['wal_commit'];
    const retention = record['wal_retention_max_bytes'];
    const onOverflow = record['on_wal_retention_exceeded'];
    const replicationServe = record['replication_serve'];
    const changelogAge = record['changelog_retention_max_age_secs'];
    const changelogBytes = record['changelog_retention_max_bytes'];
    let emitted = 0;
    if (!isNone(walCommit)) emitted += 1;
    if (!isNone(retention)) emitted += 1;
    if (!isNone(onOverflow)) emitted += 1;
    if (!isNone(replicationServe)) emitted += 1;
    if (!isNone(changelogAge)) emitted += 1;
    if (!isNone(changelogBytes)) emitted += 1;
    writer.writeMapHeader(emitted);
    if (!isNone(walCommit)) {
      writer.writeUnsigned(0);
      writeUnitEnum(writer, 'WalCommitTier', WAL_COMMIT_TIERS, walCommit);
    }
    if (!isNone(retention)) {
      writer.writeUnsigned(1);
      writeRetention(writer, retention);
    }
    if (!isNone(onOverflow)) {
      writer.writeUnsigned(2);
      writeUnitEnum(writer, 'RetentionOverflow', RETENTION_OVERFLOWS, onOverflow);
    }
    if (!isNone(replicationServe)) {
      writer.writeUnsigned(3);
      writeUnitEnum(writer, 'ReplicationServe', REPLICATION_SERVES, replicationServe);
    }
    if (!isNone(changelogAge)) {
      writer.writeUnsigned(4);
      writeRetention(writer, changelogAge);
    }
    if (!isNone(changelogBytes)) {
      writer.writeUnsigned(5);
      writeRetention(writer, changelogBytes);
    }
  },
};
