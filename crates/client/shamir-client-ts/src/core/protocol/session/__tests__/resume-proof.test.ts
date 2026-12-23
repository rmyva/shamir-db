/**
 * Tests asserting the legacy role-0 request-envelope bytes are rejected by
 * every inbound decoder (AUTH-KEY-IMPL lane 7b).
 */

import { describe, it, expect } from 'vitest';
import { decodeServerSessionFrame } from '../../../../session-wire/session.js';
import { decodeProofRequestFrame } from '../../../../session-wire/proof.js';

/** Legacy role-0 session request envelope (c4d session-envelope vector). */
const LEGACY_ROLE0_REQUEST = Uint8Array.from(
  '9400c420000000000000000000000000000000000000000000000000000000000000000007c402aabb'
    .match(/.{2}/g)!
    .map((b) => Number.parseInt(b, 16)),
);

describe('legacy role-0 request envelope removal', () => {
  it('decodeServerSessionFrame rejects the legacy role-0 request envelope', () => {
    expect(() => decodeServerSessionFrame(LEGACY_ROLE0_REQUEST)).toThrow();
  });

  it('decodeProofRequestFrame rejects the legacy role-0 request envelope', () => {
    expect(() => decodeProofRequestFrame(LEGACY_ROLE0_REQUEST)).toThrow();
  });
});
