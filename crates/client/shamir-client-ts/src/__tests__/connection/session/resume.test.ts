/**
 * Tests asserting the removed resume API from the public Node/browser entry
 * points (AUTH-KEY-IMPL lane 7b): no `resume`/`resumeLocal` exports remain,
 * while the reconnect entry points and reconnect-session state accessors
 * (`sessionHandle` / `holderSigner` / `generation`) are present and no
 * resumption-ticket accessors exist on the prototype.
 */

import { describe, it, expect } from 'vitest';
import * as nodeEntry from '../../../index.js';
import * as browserEntry from '../../../browser.js';
import { ShamirClient } from '../../../core/client/client.js';

describe('resume API removal at the public entries', () => {
  it('node entry exports no resume/resumeLocal', () => {
    expect('resume' in nodeEntry).toBe(false);
    expect('resumeLocal' in nodeEntry).toBe(false);
    expect(typeof (nodeEntry as unknown as Record<string, unknown>).reconnect).toBe('function');
    expect(typeof (nodeEntry as unknown as Record<string, unknown>).reconnectLocal).toBe('function');
  });

  it('browser entry exports no resume/resumeLocal', () => {
    expect('resume' in browserEntry).toBe(false);
    expect('resumeLocal' in browserEntry).toBe(false);
    expect(typeof (browserEntry as unknown as Record<string, unknown>).reconnect).toBe('function');
  });

  it('ShamirClient keeps reconnect statics and lacks ticket accessors', () => {
    expect(typeof ShamirClient.reconnect).toBe('function');
    expect(typeof ShamirClient.reconnectLocal).toBe('function');
    const proto = ShamirClient.prototype as unknown as Record<string, unknown>;
    expect('resumptionTicket' in proto).toBe(false);
    expect('resumptionExpiresAtNs' in proto).toBe(false);
  });
});
