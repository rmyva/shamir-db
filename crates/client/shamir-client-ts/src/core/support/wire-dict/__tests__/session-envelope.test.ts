/**
 * Tests for the removal of the legacy role-0 session-envelope codec
 * (AUTH-KEY-IMPL lane 7b): the old role-0 vector is rejected by the new server-session decoder, and
 * the surviving response / error / push legacy vectors still round-trip
 * byte-identically through the new session frame codecs.
 */

import { describe, it, expect } from 'vitest';
import {
  decodeServerSessionFrame,
  encodeSessionResponseFrame,
  encodeSessionErrorFrame,
  encodePushSessionFrame,
} from '../../../../session-wire/session.js';

function hexToBytes(hex: string): Uint8Array {
  return Uint8Array.from(hex.match(/.{2}/g)!.map((b) => Number.parseInt(b, 16)));
}

function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

describe('legacy c4d session-envelope removal', () => {
  it('the legacy role-0 request vector is rejected by decodeServerSessionFrame', () => {
    const legacyRequest = hexToBytes(
      '9400c420000000000000000000000000000000000000000000000000000000000000000007c402aabb',
    );
    expect(() => decodeServerSessionFrame(legacyRequest)).toThrow();
  });

  it('the legacy response vector decodes and re-encodes byte-identically', () => {
    const bytes = hexToBytes('930107c402aabb');
    const decoded = decodeServerSessionFrame(bytes);
    expect(decoded.kind).toBe('response');
    if (decoded.kind !== 'response') throw new Error('expected response frame');
    expect(bytesToHex(encodeSessionResponseFrame(decoded.frame))).toBe('930107c402aabb');
  });

  it('the legacy error vector decodes and re-encodes byte-identically', () => {
    const bytes = hexToBytes('9302c0af696e76616c69645f72657175657374');
    const decoded = decodeServerSessionFrame(bytes);
    expect(decoded.kind).toBe('error');
    if (decoded.kind !== 'error') throw new Error('expected error frame');
    expect(bytesToHex(encodeSessionErrorFrame(decoded.frame))).toBe(
      '9302c0af696e76616c69645f72657175657374',
    );
  });

  it('the legacy push vector decodes as push and re-encodes byte-identically', () => {
    const bytes = hexToBytes('920383000301010202');
    const decoded = decodeServerSessionFrame(bytes);
    expect(decoded.kind).toBe('push');
    if (decoded.kind !== 'push') throw new Error('expected push frame');
    expect(bytesToHex(encodePushSessionFrame(decoded.push))).toBe('920383000301010202');
  });
});
