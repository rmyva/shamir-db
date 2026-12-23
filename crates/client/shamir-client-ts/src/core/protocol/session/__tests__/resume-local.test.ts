/**
 * Tests asserting the REMOVAL of the resume/resumption-ticket API
 * (AUTH-KEY-IMPL lane 7b): the session
 * index does not export any resume entry point, and ShamirClient carries
 * the reconnect-session state (handle / holder signer / generation) instead
 * of any resumption ticket accessors.
 */

import { describe, it, expect } from 'vitest';
import { ShamirClient } from '../../../client/client.js';

describe('resume API removal (lane 7b)', () => {
  it('session index exports no resumeSession/resumeLocalSession', async () => {
    const mod = (await import('../index.js')) as Record<string, unknown>;
    expect('resumeSession' in mod).toBe(false);
    expect('resumeLocalSession' in mod).toBe(false);
  });

  it('ShamirClient has no static resume/resumeLocal and no ticket accessors', () => {
    expect('resume' in ShamirClient).toBe(false);
    expect('resumeLocal' in ShamirClient).toBe(false);
    const proto = ShamirClient.prototype as unknown as Record<string, unknown>;
    expect('resumptionTicket' in proto).toBe(false);
    expect('resumptionExpiresAtNs' in proto).toBe(false);
    // reconnect-session state lives on the instance surface instead
    expect(typeof proto.sessionHandle).toBe('function');
    expect(typeof proto.holderSigner).toBe('function');
    expect(typeof proto.generation).toBe('function');
  });
});
