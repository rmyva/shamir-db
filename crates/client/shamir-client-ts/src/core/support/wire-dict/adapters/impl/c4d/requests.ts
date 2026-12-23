/**
 * The three round C4d request adapters (`ListActivityReq`,
 * `ListShapeStatsReq`, `ResetShapeStatsReq`): hand-written serde types whose
 * NUMERIC (wire-mode) form is a derived `Wire` struct with
 * `deny_unknown_fields` over the declaration-index member ids — the
 * presence-only routing marker (`list_activity` / `list_shape_stats` /
 * `reset_shape_stats`) exists ONLY in the NAMED form and is never on the
 * numeric wire.
 *
 * Byte rules and their pinning oracles (all under
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * admin_side/`):
 * - `ListActivityReq` (`requests/list_activity_req_tests.rs`): ids
 *   `0=scope, 1=kind, 2=limit, 3=continuation` (NUMERIC line 15:
 *   `84 00 01 01 01 02 0a 03 a1 63`; NUMERIC_WITHOUT_OPTIONS line 16:
 *   `82 00 01 01 01`; NUMERIC_WITHOUT_LIMIT line 17 — omitting id 2 leaves
 *   id 3 present, the hole rule; NUMERIC_WITHOUT_CONTINUATION line 18; the
 *   declaration-index grid lines 106-110: `82 00 <scope> 01 <kind>`).
 *   Required members are `scope` and `kind` (list_activity_req.rs wire
 *   `Wire` struct lines 88-100: `scope`/`kind` required, `limit`/
 *   `continuation` `#[serde(default)]` Option); `deny_unknown_fields`
 *   (line 91) — an unknown member id is the `decode` class (oracle
 *   lines 133-137: `{0: All, 1: Sessions, 4: nil}` is `Decode`); a
 *   repeated id is serde `duplicate_field` — `decode`; a string/signed
 *   identifier is `invalid-identifier` (oracle lines 140-145); a scalar
 *   where the struct map is expected is `decode` and a positional array is
 *   `positional-struct` (oracle lines 146-147).
 * - `ListShapeStatsReq` (`requests/list_shape_stats_req_tests.rs`): ids
 *   `0=repo, 1=limit` (NUMERIC_WITH_LIMIT line 13:
 *   `82 00 a4 "main" 01 40`; NUMERIC_WITHOUT_LIMIT line 14:
 *   `81 00 a4 "main"` — one entry, so id 1 stays absent instead of
 *   receiving a default). Required member `repo`; `deny_unknown_fields`
 *   (list_shape_stats_req.rs line 67); unknown id `decode` (oracle lines
 *   73-76), string/signed identifier `invalid-identifier` (lines 82-90).
 * - `ResetShapeStatsReq` (`requests/reset_shape_stats_req_tests.rs`): id
 *   `0=repo` (NUMERIC line 12: `81 00 a4 "main"`). Required member `repo`;
 *   `deny_unknown_fields` (reset_shape_stats_req.rs line 51); unknown id
 *   `decode` (oracle lines 64-67), string identifier
 *   `invalid-identifier` (lines 68-70).
 *
 * Members `scope`/`kind` ride the shared slice codec (`ActivityScope` /
 * `ActivityKind` are unit enums of the generated `SLICE_ENUMS`, oracle
 * lines 106-110 pin their declaration indexes 0/1 and 0..4). Option
 * members decode an explicit nil as `null` and re-encode a `null`/
 * `undefined` named-form member as OMITTED (`skip_serializing_if =
 * "Option::is_none"` on the Rust `Wire` struct, list_activity_req.rs
 * lines 93-94) — never as nil.
 *
 * Trailing bytes stay the caller's `reader.finish()` duty.
 *
 * Named-form TS values: `{ scope, kind, limit?, continuation? }`,
 * `{ repo, limit? }` and `{ repo }` — absent/null optionals decode as
 * `null`; `u32` members must fit 0..0xffff_ffff.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { type StrictReader } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

/** The u32 member bound shared by `limit` (the only integer member). */
const U32_MAX = 0xffff_ffff;

/** Remap a scalar-at-struct-site header error to the `decode` class. */
function readWireStructHeader(reader: StrictReader, what: string): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', `${what}: wire struct must be a keyed map, not a scalar`);
    }
    throw error;
  }
}

/** Named-form u32 check shared by the read-time and write-time callers. */
function checkU32(raw: unknown, what: string): number {
  if (typeof raw !== 'number' || !Number.isSafeInteger(raw) || raw < 0 || raw > U32_MAX) {
    throw new TypeError(`${what} requires an unsigned 32-bit integer`);
  }
  return raw;
}

/** `Option::is_none` on the named-form side: absent and null are both None. */
function isNone(raw: unknown): boolean {
  return raw === null || raw === undefined;
}

/**
 * Shared strict read: a `deny_unknown_fields` member map whose ids are the
 * declaration indexes 0..`members.length - 1`, with `required` ids mandatory
 * and every other id an `Option` decoding nil (and absence) as `null`.
 * `members` maps the id to its reader.
 */
function readStrictMembers(
  reader: StrictReader,
  what: string,
  requiredCount: number,
  memberCount: number,
  readMember: (id: number) => unknown,
  budget: number,
): Map<number, unknown> {
  if (budget <= 0) {
    throw new WireStrictError('decode', `${what}: nested slice depth budget exceeded`);
  }
  const count = readWireStructHeader(reader, what);
  const seen = new Set<number>();
  const values = new Map<number, unknown>();
  let requiredSeen = 0;
  for (let entry = 0; entry < count; entry += 1) {
    const id = reader.readIdentifier(`${what} member id`);
    // `deny_unknown_fields` (list_activity_req.rs line 91): an unknown
    // member id is a serde `unknown_field` error — the `decode` class.
    if (typeof id !== 'number' || id < 0 || id >= memberCount || !Number.isSafeInteger(id)) {
      throw new WireStrictError('decode', `${what} denies the unknown member id ${String(id)}`);
    }
    if (seen.has(id)) {
      // A repeated member is serde's `duplicate_field` — the `decode` class.
      throw new WireStrictError('decode', `${what}: duplicate member id ${id}`);
    }
    seen.add(id);
    if (id < requiredCount) requiredSeen += 1;
    values.set(id, readMember(id));
  }
  if (requiredSeen < requiredCount) {
    // serde `missing_field` on a required member — the `decode` class.
    throw new WireStrictError('decode', `${what}: missing required member`);
  }
  return values;
}

/** Read one `Option<u32>` member: nil is `None`, else the bounded value. */
function readOptionalU32(reader: StrictReader): number | null {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return null;
  }
  const value = reader.readU64();
  if (value < 0n || value > BigInt(U32_MAX)) {
    throw new WireStrictError('decode', 'member value out of range for u32');
  }
  return Number(value);
}

/** Shared strict write: unknown named-form keys are TypeErrors. */
function checkNamedKeys(value: unknown, what: string, keys: readonly string[]): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError(`${what} requires an object named-form value`);
  }
  const record = value as Record<string, unknown>;
  for (const key of Object.keys(record)) {
    if (!keys.includes(key)) {
      throw new TypeError(`${what} named-form value has undeclared field "${key}"`);
    }
  }
  return record;
}

function requireString(record: Record<string, unknown>, key: string, what: string): string {
  const raw = record[key];
  if (raw === undefined) {
    throw new TypeError(`${what} named-form value requires "${key}"`);
  }
  if (typeof raw !== 'string') {
    throw new TypeError(`${what} ${key} requires a string`);
  }
  return raw;
}

/** The named-form keys of each adapter (the strict write-side allowlist). */
const ACTIVITY_KEYS = ['scope', 'kind', 'limit', 'continuation'] as const;
const SHAPE_KEYS = ['repo', 'limit'] as const;
const RESET_KEYS = ['repo'] as const;

export const LIST_ACTIVITY_REQ_ADAPTER: WireDictAdapter = {
  typeName: 'ListActivityReq',

  read(reader, budget) {
    // Ids `0=scope, 1=kind, 2=limit, 3=continuation` (oracle NUMERIC line
    // 15 and the declaration-index grid lines 106-110).
    const values = readStrictMembers(
      reader,
      'ListActivityReq',
      2,
      4,
      (id) => {
        if (id === 0) return sliceCodec().read(reader, 'ActivityScope', budget);
        if (id === 1) return sliceCodec().read(reader, 'ActivityKind', budget);
        // Ids 2 and 3 are `Option` members: nil decodes `None`.
        if (id === 2) return readOptionalU32(reader);
        if (reader.peekByte() === 0xc0) {
          reader.readNil();
          return null;
        }
        return reader.readStr();
      },
      budget,
    );
    return {
      scope: values.get(0),
      kind: values.get(1),
      limit: values.get(2) ?? null,
      continuation: values.get(3) ?? null,
    };
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'ListActivityReq: nested slice depth budget exceeded');
    }
    const record = checkNamedKeys(value, 'ListActivityReq', ACTIVITY_KEYS);
    const limit = record['limit'];
    const continuation = record['continuation'];
    if (!isNone(limit)) checkU32(limit, 'ListActivityReq limit');
    if (!isNone(continuation) && typeof continuation !== 'string') {
      throw new TypeError('ListActivityReq continuation requires a string');
    }
    // The plain `Wire` Serialize: `skip_serializing_if = "Option::is_none"`
    // on ids 2 and 3 (list_activity_req.rs lines 93-94) — the map header
    // counts only the EMITTED members.
    let emitted = 2;
    if (!isNone(limit)) emitted += 1;
    if (!isNone(continuation)) emitted += 1;
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(0);
    sliceCodec().write(writer, 'ActivityScope', record['scope'], budget);
    writer.writeUnsigned(1);
    sliceCodec().write(writer, 'ActivityKind', record['kind'], budget);
    if (!isNone(limit)) {
      writer.writeUnsigned(2);
      writer.writeUnsigned(checkU32(limit, 'ListActivityReq limit'));
    }
    if (!isNone(continuation)) {
      writer.writeUnsigned(3);
      writer.writeStr(continuation as string);
    }
  },
};

export const LIST_SHAPE_STATS_REQ_ADAPTER: WireDictAdapter = {
  typeName: 'ListShapeStatsReq',

  read(reader, budget) {
    // Ids `0=repo, 1=limit` (oracle NUMERIC_WITH_LIMIT line 13).
    const values = readStrictMembers(
      reader,
      'ListShapeStatsReq',
      1,
      2,
      (id) => (id === 0 ? reader.readStr() : readOptionalU32(reader)),
      budget,
    );
    return {
      repo: values.get(0),
      limit: values.get(1) ?? null,
    };
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'ListShapeStatsReq: nested slice depth budget exceeded');
    }
    const record = checkNamedKeys(value, 'ListShapeStatsReq', SHAPE_KEYS);
    const repo = requireString(record, 'repo', 'ListShapeStatsReq');
    const limit = record['limit'];
    if (!isNone(limit)) checkU32(limit, 'ListShapeStatsReq limit');
    let emitted = 1;
    if (!isNone(limit)) emitted += 1;
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(0);
    writer.writeStr(repo);
    if (!isNone(limit)) {
      writer.writeUnsigned(1);
      writer.writeUnsigned(checkU32(limit, 'ListShapeStatsReq limit'));
    }
  },
};

export const RESET_SHAPE_STATS_REQ_ADAPTER: WireDictAdapter = {
  typeName: 'ResetShapeStatsReq',

  read(reader, budget) {
    // Id `0=repo` (oracle NUMERIC line 12).
    const values = readStrictMembers(
      reader,
      'ResetShapeStatsReq',
      1,
      1,
      (id) => {
        if (id !== 0) throw new WireStrictError('decode', 'ResetShapeStatsReq denies the unknown member id');
        return reader.readStr();
      },
      budget,
    );
    return { repo: values.get(0) };
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'ResetShapeStatsReq: nested slice depth budget exceeded');
    }
    const record = checkNamedKeys(value, 'ResetShapeStatsReq', RESET_KEYS);
    const repo = requireString(record, 'repo', 'ResetShapeStatsReq');
    writer.writeMapHeader(1);
    writer.writeUnsigned(0);
    writer.writeStr(repo);
  },
};
