/**
 * Tests asserting the removed resume dispatch API surface (AUTH-KEY-IMPL
 * lane 7b): ShamirClient carries no static resume entry points and no
 * resumption-ticket accessors on its prototype, and the session index does
 * not export resume entry points.
 */

import { describe, it, expect } from 'vitest';
import { ShamirClient } from '../../../../core/client/client.js';

describe('session open dispatch: resume API removal', () => {
  it('ShamirClient.resume and ShamirClient.resumeLocal do not exist', () => {
    expect('resume' in ShamirClient).toBe(false);
    expect('resumeLocal' in ShamirClient).toBe(false);
  });

  it('the ShamirClient prototype lacks resumption ticket accessors', () => {
    const proto = ShamirClient.prototype as unknown as Record<string, unknown>;
    expect('resumptionTicket' in proto).toBe(false);
    expect('resumptionExpiresAtNs' in proto).toBe(false);
  });

  it('src/core/protocol/session/index.ts exports no resume entry points', async () => {
    const mod = (await import('../../../../core/protocol/session/index.js')) as Record<
      string,
      unknown
    >;
    expect('resumeSession' in mod).toBe(false);
    expect('resumeLocalSession' in mod).toBe(false);
  });
});
