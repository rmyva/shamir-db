import { describe, expect, it } from 'vitest';

import type { ShamirDbError } from '../../support/errors.js';
import { projectTransactionInfo } from '../../support/wire-dict/adapters/impl/c4d/bridge/project-result.js';
import { decodeDbResponse, encodeDbResponse } from '../../support/wire-dict/root/response.js';
import { responseError } from '../errors.js';

const roundTrip = (fault: Record<string, unknown>): ShamirDbError =>
  responseError(
    decodeDbResponse(encodeDbResponse({ kind: 'error', ...fault })) as unknown as Record<string, unknown>,
  ) as ShamirDbError;

describe('field faults of a refused write', () => {
  it('keeps every nested code and path on the error', () => {
    const faults = [
      { code: 'missing_required', repo: 0, path: [3] },
      { code: 'out_of_range', repo: 0, path: [4, 5] },
    ];
    const error = roundTrip({ code: 'validation', faults });
    expect(error.code).toBe('validation');
    expect(error.faults).toEqual(faults);
    expect(error.message).toContain('missing_required path=[3]');
    expect(error.message).toContain('out_of_range path=[4,5]');
    expect(error.retryable).toBe(false);
    expect(error.clientAction).toBeUndefined();
  });

  it('a single fault that names a field is its own refusal', () => {
    const error = roundTrip({ code: 'bad_format', repo: 0, path: [7] });
    expect(error.faults).toEqual([{ code: 'bad_format', repo: 0, path: [7] }]);
    expect(error.clientAction).toBe('correct_record');
  });

  it('a refusal without a field has none', () => {
    expect(roundTrip({ code: 'fk_requires_index' }).faults).toEqual([]);
    expect(roundTrip({ code: 'fk_requires_index' }).clientAction).toBe('create_index');
  });

  it('an aborted transaction keeps them beside the reason label', () => {
    const info = projectTransactionInfo({
      tx_id: 1,
      status: 'aborted',
      materialized: true,
      reason: { code: 86, repo: 0, path: [3] },
    }) as Record<string, unknown>;
    expect(info['reason']).toBe('missing_required');
    expect(info['faults']).toEqual([{ code: 'missing_required', repo: 0, path: [3] }]);
  });
});
