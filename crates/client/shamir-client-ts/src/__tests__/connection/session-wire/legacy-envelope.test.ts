/**
 * Legacy numeric session-envelope wire vectors
 * (`net/shamir-connect/test-vectors/numeric_session_envelopes.json`) pinned
 * against the NEW session frame codecs in
 * `src/session-wire/session.ts`. The old role-0 request envelope is
 * gone: its vector must be refused by every inbound/client decoder.
 */

import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  decodeServerSessionFrame,
  encodeSessionErrorFrame,
  encodeSessionResponseFrame,
  encodePushSessionFrame,
} from '../../../session-wire/session.js';
import { decodeProofRequestFrame } from '../../../session-wire/proof.js';

// src/__tests__/connection/session-wire/ → repo root is 7 directories up.
const vectorPath = resolve(
  dirname(fileURLToPath(import.meta.url)),
  '../../../../../../..',
  'crates/net/shamir-connect/test-vectors/numeric_session_envelopes.json',
);

interface Row {
  name: string;
  family: string;
  type: string;
  kind: string;
  hex: string;
}

const rows = JSON.parse(readFileSync(vectorPath, 'utf8')) as Row[];

function bytesOf(hex: string): Uint8Array {
  if (hex.length % 2 !== 0) throw new Error('vector hex must have even length');
  return Uint8Array.from(hex.match(/.{2}/g)?.map((byte) => Number.parseInt(byte, 16)) ?? []);
}

function byName(name: string): Row {
  const row = rows.find((r) => r.name === name);
  if (row === undefined) throw new Error(`vector row missing: ${name}`);
  return row;
}

describe('numeric_session_envelopes vectors vs the new session codecs', () => {
  it('yields a non-empty rows list', () => {
    expect(rows.length).toBeGreaterThan(0);
  });

  it('byte-matches the response vector `[1, rid, bin res]`', () => {
    const vector = bytesOf(byName('session-envelope-response').hex);
    const res = Uint8Array.of(0xaa, 0xbb);
    expect(Array.from(encodeSessionResponseFrame({ requestId: 7, res }))).toEqual(Array.from(vector));
    // decode → re-encode must be byte-identical (canonical).
    const decoded = decodeServerSessionFrame(vector);
    expect(decoded.kind).toBe('response');
    if (decoded.kind !== 'response') return;
    expect(decoded.frame.requestId).toBe(7);
    expect(Array.from(encodeSessionResponseFrame({ requestId: decoded.frame.requestId, res: decoded.frame.res })))
      .toEqual(Array.from(vector));
  });

  it('byte-matches the error vector `[2, nil rid, str error]`', () => {
    const vector = bytesOf(byName('session-envelope-error').hex);
    const decoded = decodeServerSessionFrame(vector);
    expect(decoded.kind).toBe('error');
    if (decoded.kind !== 'error') return;
    expect(decoded.frame.requestId).toBeUndefined();
    expect(decoded.frame.error).toBe('invalid_request');
    expect(Array.from(encodeSessionErrorFrame({ requestId: undefined, error: decoded.frame.error })))
      .toEqual(Array.from(vector));
  });

  it('byte-matches the push vector `[3, push]`', () => {
    const vector = bytesOf(byName('session-envelope-push-ready').hex);
    const decoded = decodeServerSessionFrame(vector);
    expect(decoded.kind).toBe('push');
    if (decoded.kind !== 'push') return;
    expect(Array.from(encodePushSessionFrame(decoded.push))).toEqual(Array.from(vector));
  });

  it('rejects the old role-0 request envelope everywhere', () => {
    const vector = bytesOf(byName('session-envelope-request').hex);
    expect(() => decodeServerSessionFrame(vector)).toThrow();
    expect(() => decodeProofRequestFrame(vector)).toThrow();
  });
});
