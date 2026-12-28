/**
 * Round C4l: the replication ROOT enum byte oracles — the exact literals of
 * `converted/admin_side/repl_response_tests.rs` (`repl_response_has_exact_
 * numeric_and_named_bytes` lines 104-208: the Pull-absent, Pull-full,
 * Pull-with-lineage and Error numeric frames; the typed-error matrix lines
 * 250-295; the positional rejection line 298) and the hand-derived Hello
 * frame with a NONEMPTY publication scope (the `ReplRepoInfo`/
 * `CreatePublicationOp`/`ReplScope` boundary the Rust oracle keeps
 * roundtrip-only, derived member-for-member from the declaration order of
 * `admin/types/repl/repl_ops.rs` and the generated slice tables). Each pin
 * breaks when the pinned behavior changes: a changed variant index or
 * member id changes the frame bytes; a weakened refusal makes the reject
 * cases throw.
 */

import { describe, expect, it } from 'vitest';

import { getAdapter } from '../../registry.js';
import { REPL_REQUEST_ADAPTER, REPL_RESPONSE_ADAPTER } from '../../impl/c4l/repl-roots.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { SLICE_CODEC } from '../../../root/nested.js';
import { SLICE_SPARSE_ENUMS } from '../../../ids/generated/nested.gen.js';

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

function decodeResponse(hex: string, budget = 6): unknown {
  return REPL_RESPONSE_ADAPTER.read(new StrictReader(bytesOf(hex)), budget);
}

function encodeResponse(value: unknown, budget = 6): string {
  const writer = new WireWriter();
  REPL_RESPONSE_ADAPTER.write(writer, value, budget);
  return hexOf(writer.finish());
}

function expectRejected(hex: string, kind: WireStrictError['kind']): void {
  try {
    decodeResponse(hex);
    expect.unreachable(`${hex} must be rejected`);
  } catch (error) {
    expect(error).toBeInstanceOf(WireStrictError);
    expect((error as WireStrictError).kind).toBe(kind);
  }
}

/** The named form all absent Pull options decode to. */
function pullNamed(events: Uint8Array, extra: Record<string, unknown>): Record<string, unknown> {
  return {
    variant: 'pull',
    leader_epoch: 1,
    events,
    gap_at: null,
    current_version: 3,
    repo_lineage_id: null,
    history_epoch: null,
    gap_first: null,
    gap_through: null,
    schema_digest: null,
    ...extra,
  };
}

// repl_response_tests.rs lines 104-105: {1: {0: 1, 1: bin[01 02], 3: 3}}.
const PULL_ABSENT = '8101' + '83' + '000101c40201020303';
// lines 136-141: eight members — ids 4 (lineage) stays ABSENT while 5..8
// carry 6/7/8/'s'.
const PULL_FULL = '8101' + '88' + '0001' + '01c4020102' + '0204' + '0305' + '0506' + '0607' + '0708' + '08a173';
// lines 170-176: the lineage id is the dc 0010 array16 form of 16 bytes.
const PULL_LINEAGE = '810184000101c40101030204dc001' + '0' + '0a'.repeat(16);
// repl_response_tests.rs lines 204-206: the Error frame {2: {0: 1, 1: 10}} —
// the flat numeric fault_code (WireFaultCode::Internal), no prose members.
const ERROR_FRAME = '8102820001010a';

describe('ReplRequest/ReplResponse adapters (round C4l)', () => {
  it('both root enums are registered closed under their generated names', () => {
    expect(getAdapter('ReplRequest')).toBe(REPL_REQUEST_ADAPTER);
    expect(getAdapter('ReplResponse')).toBe(REPL_RESPONSE_ADAPTER);
    expect(SLICE_CODEC.owns('ReplResponse')).toBe(true);
    expect(SLICE_CODEC.owns('ReplRequest')).toBe(true);
  });

  it('pins the Pull-absent numeric golden and re-encodes it byte for byte', () => {
    const decoded = decodeResponse(PULL_ABSENT);
    const events = new Uint8Array([0x01, 0x02]);
    // serde_bytes bin form decodes to Uint8Array; absent u64 options normalize to numbers.
    expect(decoded).toEqual(pullNamed(events, {}));
    expect(encodeResponse(decoded)).toBe(PULL_ABSENT);
  });

  it('pins the Pull-full numeric golden (ids 2..8, the id-4 hole)', () => {
    const decoded = decodeResponse(PULL_FULL) as Record<string, unknown>;
    expect(decoded['leader_epoch']).toBe(1);
    expect(decoded['gap_at']).toBe(4);
    expect(decoded['current_version']).toBe(5);
    expect(decoded['repo_lineage_id']).toBeNull();
    expect(decoded['history_epoch']).toBe(6);
    expect(decoded['gap_first']).toBe(7);
    expect(decoded['gap_through']).toBe(8);
    expect(decoded['schema_digest']).toBe('s');
    expect(encodeResponse(decoded)).toBe(PULL_FULL);
  });

  it('pins the Pull-with-lineage golden (the dc 0010 fixed-16 array form)', () => {
    const decoded = decodeResponse(PULL_LINEAGE) as Record<string, unknown>;
    expect(decoded['repo_lineage_id']).toEqual(new Uint8Array(16).fill(0x0a));
    expect(decoded['gap_at']).toBeNull();
    expect(encodeResponse(decoded)).toBe(PULL_LINEAGE);
  });

  it('pins the Error numeric golden and its named object', () => {
    const error = { variant: 'error', leader_epoch: 1, fault_code: 10 };
    expect(encodeResponse(error)).toBe(ERROR_FRAME);
    expect(decodeResponse(ERROR_FRAME)).toEqual(error);
  });

  it('round trips the Hello frame with a NONEMPTY publication scope', () => {
    // Hand-derived from the declaration order of repl_ops.rs and the
    // generated slice tables (the Rust oracle keeps this boundary
    // roundtrip-only): hello {0: 7, 1: [ReplRepoInfo]} where the repo
    // carries ten nil options and one publication {create_publication: "p",
    // scopes: [{db: "d", repo: nil, table: nil}]}.
    const scope = { db: 'd', repo: null, table: null };
    const publication = { create_publication: 'p', scopes: [scope] };
    const repo = {
      db: 'd',
      repo: 'r',
      current_version: 5,
      journal_floor: 1,
      repo_lineage_id: null,
      history_epoch: null,
      gap_first: null,
      gap_through: null,
      schema_digest: null,
      settled_version: null,
      publications: [publication],
    };
    const hello = { variant: 'hello', leader_epoch: 7, repos: [repo] };
    // Options with skip_serializing_if are OMITTED (never nil), so the scope
    // is 81 00 a1"d" (4 bytes); publication: 82 00 a1"p" 01 91 <scope> (6);
    // repo: 85 (five pairs: the four required + publications) + 0a 91 <pub> (16); hello: 81 00 +
    // payload map2 + fixarray1; frame = 2+4+1+1+10+2+6+4 = 30 bytes.
    const expected =
      '8100' + '82' + '0007' + '0191' +
      '85' +
      '00a164' + '01a172' + '0205' + '0301' +
      '0a91' +
      '8200a170' + '0191' +
      '8100a164';
    expect(bytesOf(expected).length).toBe(30);
    const encoded = encodeResponse(hello);
    expect(encoded).toBe(expected);
    const decoded = decodeResponse(expected) as Record<string, unknown>;
    expect(decoded['variant']).toBe('hello');
    const repos = decoded['repos'] as Record<string, unknown>[];
    expect(repos.length).toBe(1);
    // Repo struct versions use the same number-or-bigint normalization as generated slice structs.
    expect((repos[0]!['current_version'])).toBe(5);
    expect((repos[0]!['journal_floor'])).toBe(1);
    expect((repos[0]!['publications'] as Record<string, unknown>[])[0]!['create_publication']).toBe('p');
  });

  it('round trips the ReplRequest Hello/Pull declarations', () => {
    // admin_side/repl_request_tests.rs declaration order: hello {0: u32
    // proto_ver, 1: node_id, 2: Option<Vec<String>> capabilities},
    // pull {0: db, 1: repo, 2: from_version, 3: limit, 4: wait_ms,
    // 5: capabilities}.
    const hello = { variant: 'hello', proto_ver: 1, node_id: 'n', capabilities: null };
    const helloHex = '8100' + '82' + '0001' + '01a16e'; // {0: {0: 1, 1: "n"}} — capabilities skipped
    const writer = new WireWriter();
    REPL_REQUEST_ADAPTER.write(writer, hello, 6);
    expect(hexOf(writer.finish())).toBe(helloHex);
    expect(REPL_REQUEST_ADAPTER.read(new StrictReader(bytesOf(helloHex)), 6)).toEqual({
      variant: 'hello',
      proto_ver: 1,
      node_id: 'n',
      capabilities: null,
    });
  });

  it('rejects the typed-error matrix of repl_response_tests.rs 250-295', () => {
    expectRejected('816' + '3c0', 'invalid-identifier');
    expectRejected('8' + '1d00080', 'invalid-identifier');
    expectRejected('81a17880', 'invalid-identifier');
    expectRejected('80', 'invalid-shape');
    expectRejected('c0', 'invalid-shape');
    expectRejected('a178', 'invalid-shape');
    expectRejected('90', 'invalid-shape');
    // A two-entry error map is multiple-entries (lines 270-276).
    expectRejected('8202820001010a01820001010a', 'multiple-entries');
    // A wrong first payload member type is decode (lines 277-281).
    expectRejected('8101a178', 'decode');
    // Trailing bytes after the payload are the caller's finish() duty.
    const reader = new StrictReader(bytesOf(ERROR_FRAME + 'ff'));
    REPL_RESPONSE_ADAPTER.read(reader, 6);
    expect(() => reader.finish()).toThrowError(WireStrictError);
  });

  it('rejects the positional Error payload with the positional-struct class', () => {
    expectRejected('8102' + '93' + '01a163a16d', 'positional-struct');
  });

  it('rejects writer-side named-form violations with TypeError', () => {
    expect(() => REPL_RESPONSE_ADAPTER.write(new WireWriter(), 'pull', 6)).toThrowError(TypeError);
    expect(() => REPL_RESPONSE_ADAPTER.write(new WireWriter(), { variant: 'nope' }, 6)).toThrowError(TypeError);
    expect(() => REPL_RESPONSE_ADAPTER.write(new WireWriter(), { variant: 'error', leader_epoch: 1n }, 6)).toThrowError(TypeError);
    expect(() => REPL_REQUEST_ADAPTER.write(new WireWriter(), 42, 6)).toThrowError(TypeError);
  });

  // Round fk-2656: the error frame's flat numeric fault_code is validated
  // against the registered `WireFaultCode` sparse id table in BOTH
  // directions; the numeric named-form API is preserved (numbers and the
  // u64 bigint form still encode, never wire-name strings).
  function errorFrame(faultBytes: string): string {
    return '8102' + '82' + '0001' + '01' + faultBytes;
  }

  it('round trips the boundary registered fault ids 0 and 113 numerically', () => {
    for (const [id, hex] of [[0, '00'], [113, '71']] as const) {
      const frame = errorFrame(hex);
      const decoded = decodeResponse(frame) as Record<string, unknown>;
      expect(decoded['variant']).toBe('error');
      expect(decoded['fault_code']).toBe(id);
      expect(encodeResponse({ variant: 'error', leader_epoch: 1, fault_code: id })).toBe(frame);
    }
  });

  it('accepts every registered id of the generated sparse table on the read side', () => {
    for (const id of SLICE_SPARSE_ENUMS['WireFaultCode'] as unknown as readonly (readonly [string, number])[]) {
      const decoded = decodeResponse(errorFrame(id[1].toString(16).padStart(2, '0'))) as Record<string, unknown>;
      expect(decoded['fault_code']).toBe(id[1]);
    }
  });

  it.each([22, 51, 52, 53])('refuses the retired fault hole id %i with the decode class', (retired) => {
    expectRejected(errorFrame(retired.toString(16).padStart(2, '0')), 'decode');
  });

  it('refuses ids beyond the sparse table with the decode class, including the u64 boundary', () => {
    expectRejected(errorFrame('72'), 'decode'); // 114, one past the renamed tail id 113
    // u64 max: 0xcf + eight ff bytes.
    expectRejected(errorFrame('cfffffffffffffffff'), 'decode');
  });

  it('refuses unregistered ids on the write side with TypeError', () => {
    const writer = new WireWriter();
    expect(() => REPL_RESPONSE_ADAPTER.write(writer, { variant: 'error', leader_epoch: 1, fault_code: 22 }, 6)).toThrowError(TypeError);
    expect(() => REPL_RESPONSE_ADAPTER.write(writer, { variant: 'error', leader_epoch: 1, fault_code: 114 }, 6)).toThrowError(TypeError);
    // The numeric API: a wire-name string is NOT accepted either.
    expect(() => REPL_RESPONSE_ADAPTER.write(writer, { variant: 'error', leader_epoch: 1, fault_code: 'Internal' }, 6)).toThrowError(TypeError);
  });

  it('preserves the numeric API for the u64 bigint form of a registered id', () => {
    const writer = new WireWriter();
    REPL_RESPONSE_ADAPTER.write(writer, { variant: 'error', leader_epoch: 1, fault_code: 10n }, 6);
    expect(hexOf(writer.finish())).toBe(ERROR_FRAME);
  });

  it('refuses an absent fault_code on both sides', () => {
    // The generated table row is `option: false`: {2: {0: 1}} is decode.
    expectRejected('8102' + '81' + '0001', 'decode');
    expect(() => REPL_RESPONSE_ADAPTER.write(new WireWriter(), { variant: 'error', leader_epoch: 1 }, 6)).toThrowError(TypeError);
  });
});
