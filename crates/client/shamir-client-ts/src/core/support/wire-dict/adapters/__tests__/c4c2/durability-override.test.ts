/**
 * Round C4c-2 item 3: the `DurabilityOverride` adapter — the plain derived
 * serde of
 * `crates/query/shamir-query-types/src/durability/durability_override.rs`
 * lines 56-79, pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * ddl_side/repo_repl_source_tests/repo_ops_tests.rs`. The exact literals
 * below are the oracle's own byte arrays: the inner map of
 * `CREATE_DURABILITY_FULL` (lines 59-67), the inner map of
 * `ALTER_DURABILITY_U64_MAX` (lines 75-81), the empty default map of
 * `ALTER_WITH_DEFAULT_DURABILITY` (line 70) and the rejection cases after
 * line 230. Validated against the actual Rust decode/re-encode in CI.
 */

import { describe, expect, it } from 'vitest';

import { DURABILITY_OVERRIDE_ADAPTER } from '../../impl/c4c2/durability-override.js';
import { getAdapter } from '../../registry.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { SLICE_CODEC, sliceDepthBudget } from '../../../root/nested.js';

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

function decode(hex: string, budget = 4): unknown {
  return DURABILITY_OVERRIDE_ADAPTER.read(new StrictReader(bytesOf(hex)), budget);
}

function encodeRoundTrip(value: Record<string, unknown>, hex: string): void {
  const writer = new WireWriter();
  DURABILITY_OVERRIDE_ADAPTER.write(writer, value, 4);
  expect(hexOf(writer.finish())).toBe(hex);
  expect(decode(hex)).toEqual(value);
}

/** Assert a hex frame is rejected with exactly the given error class. */
function expectRejected(hex: string, kind: WireStrictError['kind']): void {
  try {
    decode(hex);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe(kind);
  }
}

describe('DurabilityOverride adapter (round C4c-2 item 3)', () => {
  it('is registered closed under its generated SLICE_ADAPTERS name', () => {
    expect(getAdapter('DurabilityOverride')).toBe(DURABILITY_OVERRIDE_ADAPTER);
    expect(DURABILITY_OVERRIDE_ADAPTER.typeName).toBe('DurabilityOverride');
    expect(SLICE_CODEC.owns('DurabilityOverride')).toBe(true);
  });

  it('encodes the default override as the empty fixmap (ALTER_WITH_DEFAULT_DURABILITY inner map)', () => {
    // Oracle line 70: `0x80` — durability: Some(DurabilityOverride::default()).
    // Decode explicitly provides all four Option members as `null`.
    const noneValue = {
      wal_commit: null,
      wal_retention_max_bytes: null,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    };
    const writer = new WireWriter();
    DURABILITY_OVERRIDE_ADAPTER.write(writer, {}, 4);
    expect(hexOf(writer.finish())).toBe('80');
    expect(decode('80')).toEqual(noneValue);
    encodeRoundTrip(noneValue, '80');
  });

  it('pins the exact oracle bytes of CREATE_DURABILITY_FULL (lines 59-67)', () => {
    // 84 00 01 01 a4 "1024" 02 01 03 01: Synced = index 1, "1024" decimal
    // STRING, DeclareGap = index 1, CompletedReseed = index 1.
    const hex = `84000101a43130323402010301`;
    encodeRoundTrip(
      {
        wal_commit: 'synced',
        wal_retention_max_bytes: 1024n,
        on_wal_retention_exceeded: 'declare_gap',
        replication_serve: 'completed_reseed',
      },
      hex,
    );
    // Byte-level recount of oracle lines 54-58: header 1 + id0 pair 2 +
    // id1 pair 6 + id2 pair 2 + id3 pair 2 = 13.
    expect(bytesOf(hex).length).toBe(13);
  });

  it('skips None fields and counts only emitted entries', () => {
    // Only id1 present: fixmap1 + key + value (oracle ALTER_DURABILITY_U64_MAX
    // recount lines 72-81).
    encodeRoundTrip(
      {
        wal_commit: null,
        wal_retention_max_bytes: 1024n,
        on_wal_retention_exceeded: null,
        replication_serve: null,
      },
      '8101a431303234',
    );
    // Only id0 present.
    encodeRoundTrip(
      {
        wal_commit: 'buffered',
        wal_retention_max_bytes: null,
        on_wal_retention_exceeded: null,
        replication_serve: null,
      },
      '810000',
    );
    // Only id2 present.
    encodeRoundTrip(
      {
        wal_commit: null,
        wal_retention_max_bytes: null,
        on_wal_retention_exceeded: 'refuse_writes',
        replication_serve: null,
      },
      '810200',
    );
    // Only id3 present.
    encodeRoundTrip(
      {
        wal_commit: null,
        wal_retention_max_bytes: null,
        on_wal_retention_exceeded: null,
        replication_serve: 'durable',
      },
      '810300',
    );
  });

  it('pins the u64::MAX decimal-string extreme of ALTER_DURABILITY_U64_MAX (lines 75-81)', () => {
    const hex = `8101b43138343436373434303733373039353531363135`;
    // Decode explicitly provides ALL FOUR fields (the Rust `None`s are null).
    encodeRoundTrip(
      {
        wal_commit: null,
        wal_retention_max_bytes: 18446744073709551615n,
        on_wal_retention_exceeded: null,
        replication_serve: null,
      },
      hex,
    );
    expect(bytesOf(hex).length).toBe(23); // oracle recount: header 1 + id1 pair 2 + fixstr(20) = 23.
  });

  it('accepts the legacy unsigned-integer retention form on decode', () => {
    // Untagged `Number(u64)` arm: id1 = 1; the absent Options decode as null.
    const withRetention = (retention: bigint) => ({
      wal_commit: null,
      wal_retention_max_bytes: retention,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    });
    expect(decode('810101')).toEqual(withRetention(1n));
    expect(decode('8101ce00000400')).toEqual(withRetention(1024n));
  });

  it('accepts every full integer marker class of the serde u64 visitor and canonicalizes to the decimal string', () => {
    // The untagged `Number(u64)` arm deserializes via serde's
    // `deserialize_u64`, whose visitor accepts all unsigned marker widths
    // (uint8/16/32/64) and nonnegative signed widths (int8/16/32/64).
    // Each is map {1: integer} (outer prefix `8101`); decoding yields
    // retention 1n and re-encoding always emits the canonical decimal
    // string form `8101a131`.
    const withRetention = (retention: bigint) => ({
      wal_commit: null,
      wal_retention_max_bytes: retention,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    });
    // Each row: [integer value marker hex, decoded retention, canonical
    // FULL map hex]. Decode the exact input into the full named value (all
    // four members present, Options as null), then feed the ACTUAL decoded
    // value back through `write` and assert the canonical decimal STRING
    // frame byte for byte.
    const rows: Array<[string, bigint, string]> = [
      ['01', 1n, '8101a131'], // fixint 1
      ['cc01', 1n, '8101a131'], // uint8 +1
      ['cd0001', 1n, '8101a131'], // uint16 +1
      ['ce00000400', 1024n, '8101a431303234'], // uint32 1024 → "1024"
      ['cf0000000000000001', 1n, '8101a131'], // uint64 +1
      ['d001', 1n, '8101a131'], // int8 +1 (nonnegative)
      ['d10001', 1n, '8101a131'], // int16 +1 (nonnegative)
      ['d200000001', 1n, '8101a131'], // int32 +1 (nonnegative)
      ['d30000000000000001', 1n, '8101a131'], // int64 +1 (nonnegative)
      ['cfffffffffffffffff', 18446744073709551615n, '8101b43138343436373434303733373039353531363135'], // uint64 max → u64::MAX decimal string
    ];
    for (const [valueHex, retention, canonicalHex] of rows) {
      const decoded = decode(`8101${valueHex}`);
      expect(decoded).toEqual(withRetention(retention));
      const writer = new WireWriter();
      DURABILITY_OVERRIDE_ADAPTER.write(writer, decoded as Record<string, unknown>, 4);
      expect(hexOf(writer.finish())).toBe(canonicalHex);
    }
    // Negative fixint -31 is rejected by the u64 visitor.
    expectRejected('8101e1', 'decode');
  });

  it('rejects zero retention in both wire forms with the decode class', () => {
    // Zero is `custom("value must be nonzero")` (durability_override.rs 43-45).
    expectRejected('810100', 'decode'); // integer 0
    expectRejected('8101a130', 'decode'); // string "0"
    // Zero semantics are independent of the marker: every number routes the
    // u64 visitor, then `NonZeroU64::new` rejects (durability_override.rs
    // 43-45).
    expectRejected('8101cc00', 'decode'); // uint8 0
    expectRejected('8101d000', 'decode'); // signed int8 0
  });

  it('accepts the string parse contract of Rust str.parse::<u64> (+1, leading zeros) and re-encodes canonically', () => {
    // `+1`, `"01"`, `"0001"` and a >20-character leading-zero digit string
    // all parse to 1; the named form canonicalizes each to `1n` and the
    // adapter re-encodes every one to the canonical decimal string `"1"`.
    const withRetention = (retention: bigint) => ({
      wal_commit: null,
      wal_retention_max_bytes: retention,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    });
    // Each row: full input hex → decoded retention 1n; re-encoding the named
    // value is always the canonical decimal string "1" (`8101a131`).
    const acceptedStringHexes = [
      '8101a22b31', // "+1" — optional leading `+`
      '8101a23031', // "01" — leading zeros allowed
      '8101a430303031', // "0001" — leading zeros allowed (a4 = 4-byte fixstr)
      // 22 characters: 21 leading zeros then `1` (fixstr marker b0 + 22).
      `8101b6${'30'.repeat(21)}31`,
    ];
    for (const hex of acceptedStringHexes) {
      const decoded = decode(hex);
      expect(decoded).toEqual(withRetention(1n));
      // Re-encode the ACTUAL decoded named value of each form.
      const writer = new WireWriter();
      DURABILITY_OVERRIDE_ADAPTER.write(writer, decoded as Record<string, unknown>, 4);
      expect(hexOf(writer.finish())).toBe('8101a131');
    }
  });

  it('rejects whitespace, sign-only and negative retention strings with the decode class', () => {
    expectRejected('8101a23120', 'decode'); // "1 " (trailing whitespace)
    expectRejected('8101a22031', 'decode'); // " 1" (leading whitespace)
    expectRejected('8101a12b', 'decode'); // "+" (sign-only)
    expectRejected('8101a12d', 'decode'); // "-" (sign-only)
    expectRejected('8101a22d31', 'decode'); // "-1"
  });

  it('rejects trailing line terminators that JS regex `$` would wrongly accept', () => {
    // JS `$` matches before a final line terminator and `BigInt` ignores
    // whitespace, but Rust `str.parse::<u64>()` rejects ANY whitespace,
    // including `\n` and `\r` — an exact full-string match is required.
    expectRejected('8101a2310a', 'decode'); // "1\n" (trailing newline, fixstr len 2)
    expectRejected('8101a2310d', 'decode'); // "1\r" (trailing carriage return)
    expectRejected('8101a3310a0d', 'decode'); // "1\n\r" (trailing newline + CR, fixstr len 3)
    expectRejected('8101a3310d0a', 'decode'); // "1\r\n" (trailing CRLF)
    expectRejected('8101a32b310a', 'decode'); // "+1\n" (sign form too, fixstr len 3)
  });

  it('rejects unparsable and out-of-range retention strings with the decode class', () => {
    expectRejected('8101a178', 'decode'); // "x" (parse error, line 39)
    expectRejected('8101a23178', 'decode'); // "1x" (malformed digits after a valid prefix)
    expectRejected('8101a22b78', 'decode'); // "+x" (sign followed by a non-digit)
    // "18446744073709551616" (2^64) does not parse as u64.
    expectRejected('8101b43138343436373434303733373039353531363136', 'decode');
  });

  it('rejects negative signed integer markers with the decode class', () => {
    expectRejected('8101d0ff', 'decode'); // int8 -1
    expectRejected('8101d1ffff', 'decode'); // int16 -1
    expectRejected('8101d2ffffffff', 'decode'); // int32 -1
    expectRejected('8101d3ffffffffffffffff', 'decode'); // int64 -1
    expectRejected('8101e1', 'decode'); // negative fixint -31
    expectRejected('8101c3', 'decode'); // bool
  });

  it('decodes an explicit nil on EVERY option member as null (decode roundtrip)', () => {
    // `Option::<Wire>::deserialize` accepts MessagePack nil as `None` for all
    // four members (durability_override.rs lines 28-46 route retention
    // through the same helper): `c0` decodes to `null`, same as absent.
    const noneValue = {
      wal_commit: null,
      wal_retention_max_bytes: null,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    };
    // id0 = nil (fixmap1 + id + nil).
    expect(decode('8100c0')).toEqual(noneValue);
    // id1 = nil: the retention helper is wrapped in `Option`, so nil is None.
    expect(decode('8101c0')).toEqual(noneValue);
    // id2 = nil.
    expect(decode('8102c0')).toEqual(noneValue);
    // id3 = nil.
    expect(decode('8103c0')).toEqual(noneValue);
    // Mixed: Some enums alongside an explicit nil retention.
    encodeRoundTrip(
      {
        wal_commit: 'synced',
        wal_retention_max_bytes: null,
        on_wal_retention_exceeded: 'refuse_writes',
        replication_serve: null,
      },
      // fixmap2: 00 synced(01), 02 refuse_writes(00) — the nil retention is
      // omitted on encode (`skip_serializing_if`).
      '8200010200',
    );
  });

  it('rejects out-of-range and negative enum indices with the decode class', () => {
    // WalCommitTier declares indices 0..=1; RetentionOverflow and
    // ReplicationServe likewise (nested.ts lines 130-139).
    expectRejected('810002', 'decode');
    expectRejected('810202', 'decode');
    expectRejected('810302', 'decode');
    // Negative (signed) index markers are `decode` via readU64.
    expectRejected('8100d0ff', 'decode');
  });

  it('rejects unknown member ids with the decode class (deny_unknown_fields)', () => {
    // 6 is the first id after the declared members.
    expectRejected('8106c0', 'decode');
    expectRejected('8109c0', 'decode');
  });

  it('rejects duplicate member ids and wrong member value types with the decode class', () => {
    // Duplicate id0: serde's duplicate-field error, `decode`.
    expectRejected('8200000001', 'decode');
    // Wrong member type: id0 is a string, not an enum index.
    expectRejected('8100a178', 'decode');
    // Wrong member type: id1 map value where a string/integer is expected.
    expectRejected('810180', 'decode');
  });

  it('keeps the structural classes of the strict decoder', () => {
    // Positional array where the struct map is expected: `positional-struct`
    // (oracle lines 258-262).
    expectRejected('90', 'positional-struct');
    // Scalar where the struct map is expected: `decode` (the Rust
    // `StrictIds::deserialize_struct` only special-cases positional arrays;
    // a scalar falls through to rmp-serde's struct decode).
    expectRejected('c0', 'decode');
    expectRejected('a178', 'decode');
    // Truncated input stays `decode`.
    expectRejected('82', 'decode');
    expectRejected('', 'decode');
  });

  it('rejects depth-budget exhaustion with the decode class', () => {
    expect(() => decode('80', 0)).toThrowError(WireStrictError);
  });

  it('rejects writer-side named-form violations with TypeError', () => {
    expect(() => DURABILITY_OVERRIDE_ADAPTER.write(new WireWriter(), 'x', 4)).toThrowError(TypeError);
    expect(() => DURABILITY_OVERRIDE_ADAPTER.write(new WireWriter(), null, 4)).toThrowError(TypeError);
    // Undeclared named-form field.
    expect(() =>
      DURABILITY_OVERRIDE_ADAPTER.write(new WireWriter(), { unknown: 1 }, 4),
    ).toThrowError(TypeError);
    // Zero or out-of-range retention.
    expect(() =>
      DURABILITY_OVERRIDE_ADAPTER.write(new WireWriter(), { wal_retention_max_bytes: 0n }, 4),
    ).toThrowError(TypeError);
    expect(() =>
      DURABILITY_OVERRIDE_ADAPTER.write(new WireWriter(), { wal_retention_max_bytes: -1n }, 4),
    ).toThrowError(TypeError);
    expect(() =>
      DURABILITY_OVERRIDE_ADAPTER.write(new WireWriter(), { wal_retention_max_bytes: 1.5 }, 4),
    ).toThrowError(TypeError);
    // Unknown enum variant name.
    expect(() =>
      DURABILITY_OVERRIDE_ADAPTER.write(new WireWriter(), { wal_commit: 'turbo' }, 4),
    ).toThrowError(TypeError);
  });

  it('round trips through the nested slice codec dispatch', () => {
    const value = {
      wal_commit: 'synced',
      wal_retention_max_bytes: 1024n,
      on_wal_retention_exceeded: 'declare_gap',
      replication_serve: 'completed_reseed',
    };
    const writer = new WireWriter();
    SLICE_CODEC.write(writer, 'DurabilityOverride', value, 4);
    const bytes = writer.finish();
    expect(hexOf(bytes)).toBe('84000101a43130323402010301');
    const decoded = SLICE_CODEC.read(new StrictReader(bytes), 'DurabilityOverride', 4);
    expect(decoded).toEqual(value);
  });
});

// ── lane #2618: the reader's reply scope INHERITS into the adapter ──────────
//
// (a) a reader reply scope reaches the nested `DurabilityOverride` of the
// status reply through `readSliceValue`, (b) a REPEAT of the same unknown
// member id stays the `decode` class, (c) strict standalone decode keeps
// refusing the unknown member.

describe('DurabilityOverride reply tolerance (lane #2618)', () => {
  it('the reader reply scope reaches the adapter; its duplicate refuses; strict refuses', () => {
    // map(2): 0 = WalCommitTier::buffered, 9 = nil (the unknown member).
    const once = bytesOf('8200000900');
    expect(() => SLICE_CODEC.read(new StrictReader(once), 'DurabilityOverride', sliceDepthBudget())).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    expect(new StrictReader(once).inReplyScope((r) => SLICE_CODEC.read(r, 'DurabilityOverride', sliceDepthBudget()))).toEqual({
      wal_commit: 'buffered',
      wal_retention_max_bytes: null,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    });
    // map(3): 0, 9, 9 — the SAME unknown id twice is `decode` in the reply.
    const twice = bytesOf('83000009000900');
    expect(() => new StrictReader(twice).inReplyScope((r) => SLICE_CODEC.read(r, 'DurabilityOverride', sliceDepthBudget())))
      .toThrowError(expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }));
    // The adapter alone refuses the duplicate in its tolerant arm too.
    expect(() => DURABILITY_OVERRIDE_ADAPTER.read(new StrictReader(twice), 4, true)).toThrowError(
      expect.objectContaining({ name: 'WireStrictError', kind: 'decode' }),
    );
    // The adapter alone skips a SINGLE unknown member in the tolerant arm.
    expect(DURABILITY_OVERRIDE_ADAPTER.read(new StrictReader(once), 4, true)).toEqual({
      wal_commit: 'buffered',
      wal_retention_max_bytes: null,
      on_wal_retention_exceeded: null,
      replication_serve: null,
    });
  });
});
