/**
 * Inner `SubscriptionData` bin union oracles — every vector fixture is
 * read at runtime from the shared lane-1 Rust vectors
 * (`.../wire_dictionary/vectors/numeric_vectors.json`, the SAME file the
 * Rust `vector_tests.rs` asserts); remaining literals are quoted
 * verbatim from `data_tests.rs` / `refusal_tests.rs` and named by their
 * source test. The accept fixtures run through the SAME receive path
 * the demux and the public handle call (`SubscriptionHandle.decodeData`
 * → `decodeSubscriptionData`).
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  decodeSubscriptionData,
  encodeSubscriptionData,
} from '../data.js';
import { decodePush, encodePush } from '../push.js';
import { SubscriptionRouter } from '../../../../../../../client/subscription-router.js';
import { SubscriptionHandle } from '../../../../../../../client/subscription-handle.js';

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

/** One record of `numeric_vectors.json`. */
interface VectorRecord {
  readonly name: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

// The shared lane-1 JSON rows below previously drifted rust-side (each
// re-used field id 0 where the source_ordinal id belongs); they now
// match the authoritative data_tests.rs bytes, so `vectorBytes` reads
// them straight from the shared file.
function vectorBytes(name: string): Uint8Array {
  const found = vectors.find((v) => v.name === name);
  if (found === undefined) throw new Error(`vector ${name} not found`);
  return hex(found.hex);
}

/** The PRODUCTION receive path: outer push frame → router event → handle. */
function receiveThroughHandle(data: Uint8Array): ReturnType<SubscriptionHandle['decodeData']> {
  const frame = encodePush({ kind: 'event', kindId: 0, sub: 1, seq: 2, data });
  const push = decodePush(frame);
  const handle = new SubscriptionHandle(1, new SubscriptionRouter());
  return handle.decodeData({ kind: push.kind, seq: push.seq, data: push.data });
}

// data_tests.rs the committed 60-byte populated BatchResponse body
const REACTIVE_SUCCESS_BODY_HEX = '860007018100810190029003810181000104050586000101000529062a07c30800';

describe('inner SubscriptionData union', () => {
  it('live_records variants decode with presence tracked', () => {
    const bytes = vectorBytes('subdata-live-records');
    const record = decodeSubscriptionData(bytes);
    expect(record.variant).toBe('records');
    if (record.variant !== 'records') return;
    expect(record.table).toBe('users');
    expect(record.op).toBe('put');
    expect(record.key).toBe('k');
    expect(record.value).toBe(42);
    expect(record.valuePresent).toBe(true);
    expect(record.commitVersion).toBe(7n);
    expect(encodeSubscriptionData(record)).toEqual(bytes);
  });

  it('omitted_value vs present_nil are distinguished', () => {
    const absent = decodeSubscriptionData(vectorBytes('subdata-live-records-absent-value'));
    if (absent.variant !== 'records') throw new Error('expected records');
    expect(absent.valuePresent).toBe(false);
    expect(absent.value).toBeUndefined();
    expect(absent.commitVersion).toBe(3n);

    const presentNil = decodeSubscriptionData(vectorBytes('subdata-live-records-present-nil'));
    if (presentNil.variant !== 'records') throw new Error('expected records');
    expect(presentNil.valuePresent).toBe(true);
    expect(presentNil.value).toBeNull();
    expect(encodeSubscriptionData(presentNil)).toEqual(vectorBytes('subdata-live-records-present-nil'));
  });

  it('keys rows read the VERSION in field 3 (was misread as the Records value)', () => {
    const bytes = vectorBytes('subdata-keys-delete');
    const keys = decodeSubscriptionData(bytes);
    expect(keys.variant).toBe('keys');
    if (keys.variant !== 'keys') return;
    expect(keys.table).toBe('users');
    expect(keys.op).toBe('delete');
    expect(keys.key).toBe('k');
    expect(keys.commitVersion).toBe(9n);
    expect(keys).not.toHaveProperty('value');
    expect(encodeSubscriptionData(keys)).toEqual(bytes);
  });

  it('snapshot rows reuse 0/1 with version 0 (data_tests.rs)', () => {
    const snapshot = decodeSubscriptionData(vectorBytes('subdata-snapshot-records'));
    if (snapshot.variant !== 'records') throw new Error('expected records');
    expect(snapshot.commitVersion).toBe(0n);
    // The user value is the literal DVal tree shared with the write ops: a
    // document map is keyed by the canonical FieldId BIN key (`c4 01 01` for
    // field id 1), whose named form is the bigint field id.
    expect(snapshot.value).toEqual({ entries: [{ key: 1n, value: 'k' }] });
    const keysSnapshot = decodeSubscriptionData(vectorBytes('subdata-snapshot-keys'));
    if (keysSnapshot.variant !== 'keys') throw new Error('expected keys');
    expect(keysSnapshot.commitVersion).toBe(0n);
  });

  it('live and snapshot Keys rows pass through the production receive path', () => {
    const live = receiveThroughHandle(vectorBytes('subdata-keys-delete'));
    expect(live?.variant).toBe('keys');
    if (live?.variant === 'keys') expect(live.commitVersion).toBe(9n);
    const snapshot = receiveThroughHandle(vectorBytes('subdata-snapshot-keys'));
    expect(snapshot?.variant).toBe('keys');
    if (snapshot?.variant === 'keys') expect(snapshot.commitVersion).toBe(0n);
  });

  it('reactive success decodes the bare BatchResponse (data_tests.rs)', () => {
    const ok = decodeSubscriptionData(vectorBytes('subdata-reactive-success-minimal'));
    expect(ok.variant).toBe('reactive-success');
    if (ok.variant !== 'reactive-success') return;
    const response = ok.response as { id?: unknown; execution_time_us?: unknown };
    expect(response.id).toBe(7);
    expect(response.execution_time_us).toBe(5);
    expect(encodeSubscriptionData(ok)).toEqual(vectorBytes('subdata-reactive-success-minimal'));
  });

  it('populated_reactive_parity_is_33_bytes (data_tests.rs)', () => {
    const body = hex(REACTIVE_SUCCESS_BODY_HEX);
    expect(body.length).toBe(33);
    const full = new Uint8Array([0x81, 0x02, ...body]);
    const data = decodeSubscriptionData(full);
    expect(data.variant).toBe('reactive-success');
    if (data.variant !== 'reactive-success') return;
    const results = (data.response as { results?: Record<string, unknown> }).results ?? {};
    // The results map keys are the NUMERIC OpSlots as decimal strings.
    expect(Object.keys(results)).toContain('0');
    expect(encodeSubscriptionData(data)).toEqual(full);
  });

  it('reactive failure decodes the numeric WireFault frame (data_tests.rs)', () => {
    const err = decodeSubscriptionData(vectorBytes('subdata-reactive-error'));
    expect(err.variant).toBe('reactive-error');
    if (err.variant !== 'reactive-error') return;
    // {3: {0: {0: 10}}} — WireFault(Internal), code only, no prose member.
    expect(err.error).toEqual({ code: 10 });
    expect(encodeSubscriptionData(err)).toEqual(vectorBytes('subdata-reactive-error'));
  });

  it('reactive failure keeps a future numeric fault code (65535)', () => {
    const bytes = hex('810381008100cdffff');
    const err = decodeSubscriptionData(bytes);
    expect(err.variant).toBe('reactive-error');
    if (err.variant !== 'reactive-error') return;
    expect(err.error).toEqual({ code: 'unknown_fault(65535)' });
    expect(encodeSubscriptionData(err)).toEqual(bytes);
  });

  it('reactive failure accepts the full optional-member frame (wire_fault.rs 486-545)', () => {
    // {3: {0: {0: 10, 2: 5}}} — WireFault(Internal) with repo scope 5;
    // the Rust decoder accepts optional members 2..=10, so the widened
    // acceptance set must match (valid per `WireFault::validate`).
    const bytes = hex('8103810082000a0205');
    const err = decodeSubscriptionData(bytes);
    expect(err.variant).toBe('reactive-error');
    if (err.variant !== 'reactive-error') return;
    expect(err.error).toEqual({ code: 10, repo: 5n });
    expect(encodeSubscriptionData(err)).toEqual(bytes);
  });

  it('reactive WireFault validate refusals match Rust (wire_fault.rs 303-324, 411-437)', () => {
    // `fault path requires repo scope` (wire_fault.rs 420-422).
    expect(() => decodeSubscriptionData(hex('8103810082000a039101'))).toThrow();
    // `ambiguous output requires op trace and column` (wire_fault.rs 423-427).
    expect(() => decodeSubscriptionData(hex('8103810081000d'))).toThrow();
    // `op trace and column are only valid for ambiguous output` (wire_fault.rs 428-432).
    expect(() => decodeSubscriptionData(hex('8103810082000a049101'))).toThrow();
    // `field path must not be empty` (field_path.rs 120-121 via wire_fault.rs 516).
    expect(() => decodeSubscriptionData(hex('8103810083000a02010390'))).toThrow();
    // `field id must be nonzero` (field_path.rs 65 via wire_fault.rs 516).
    expect(() => decodeSubscriptionData(hex('8103810083000a0201039100'))).toThrow();
    // `too many leaf WireFaults` (wire_fault.rs 346/369; MAX_LEAF_FAULTS = 32 at 195):
    // {3: {0: {0: 10, 10: [33 × {0: 10}]}}} built programmatically.
    const faultBytes = hex('82000a0adc0021');
    const leaf = hex('81000a');
    const leaves = new Uint8Array(faultBytes.length + 33 * leaf.length);
    leaves.set(faultBytes, 0);
    for (let i = 0; i < 33; i += 1) leaves.set(leaf, faultBytes.length + i * leaf.length);
    const bin = new Uint8Array([...hex('81038100'), ...leaves]);
    expect(() => decodeSubscriptionData(bin)).toThrow();
  });

  it('two_layer_event: the outer bin payload decodes as the union root', () => {
    const frame = decodePush(
      encodePush({ kind: 'event', kindId: 0, sub: 1, seq: 2, data: vectorBytes('subdata-live-records') }),
    );
    expect(frame.data).toBeDefined();
    const inner = decodeSubscriptionData(frame.data as Uint8Array);
    expect(inner.variant).toBe('records');
    expect(encodeSubscriptionData(inner)).toEqual(vectorBytes('subdata-live-records'));
  });

  it('empty_data_bin_is_refused (refusal_tests.rs)', () => {
    expect(() => decodeSubscriptionData(new Uint8Array())).toThrow();
  });

  it('malformed_inner_data_is_refused (refusal_tests.rs)', () => {
    const bin = new Uint8Array([...vectorBytes('subdata-live-records'), 0x00]);
    expect(() => decodeSubscriptionData(bin)).toThrow(/trailing/i);
  });

  it('live Keys rows decode commit_version from field 3 and a populated ordinal', () => {
    const bytes = vectorBytes('subdata-live-keys-commit-42');
    const keys = decodeSubscriptionData(bytes);
    expect(keys.variant).toBe('keys');
    if (keys.variant !== 'keys') return;
    expect(keys.table).toBe('users');
    expect(keys.op).toBe('delete');
    expect(keys.key).toBe('k');
    expect(keys.commitVersion).toBe(42n);
    expect(encodeSubscriptionData(keys)).toEqual(bytes);
  });

  it('data_field_rules_are_enforced (refusal_tests.rs)', () => {
    expect(() => decodeSubscriptionData(vectorBytes('subdata-reject-bad-op-tag'))).toThrow(); // op tag 2
    expect(() => decodeSubscriptionData(hex('81018400a57573657273010102a16b0403'))).toThrow(); // Keys with a value hole
    expect(() => decodeSubscriptionData(hex('81008400a57573657273010002a16b0303'))).toThrow(); // Records missing version
  });

  it('db_root_wrapped_reactive_success_is_refused (refusal_tests.rs)', () => {
    expect(() => decodeSubscriptionData(vectorBytes('subdata-reject-db-root-reactive'))).toThrow();
  });

  it('unions_do_not_cross_decode (refusal_tests.rs)', () => {
    expect(() => decodeSubscriptionData(vectorBytes('subdata-reject-grant-tag'))).toThrow(); // grant into data
    expect(() => decodeSubscriptionData(hex('8103'))).toThrow(); // ReactiveError missing field
  });
});

describe('the table incarnation of a change', () => {
  const incarnation = new Uint8Array(16).fill(9);

  it.each(['records', 'keys'] as const)('%s carry it and omit it when unknown', (variant) => {
    const bare = {
      variant,
      table: 'users',
      op: 'delete' as const,
      key: 'k',
      valuePresent: false,
      commitVersion: 3n,
      sourceOrdinal: 0,
    };
    const without = encodeSubscriptionData(bare);
    const carrying = encodeSubscriptionData({ ...bare, incarnation });
    expect(carrying.length).toBeGreaterThan(without.length);
    expect(decodeSubscriptionData(without)).not.toHaveProperty('incarnation');
    expect(decodeSubscriptionData(carrying)).toMatchObject({ variant, incarnation });
  });
});
