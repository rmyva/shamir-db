import { describe, expect, it } from 'vitest';

import { DictionaryCache } from '../dictionary-cache.js';
import { deinternRecords } from '../dictionary-records.js';

import type { BatchResponse } from '../../../types/write/batch.js';

describe('id-keyed record de-interning (FK1-D §4)', () => {
  it('decodes a little-endian field-id key back to its spelling', async () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([{
      database: 'app',
      repo: 'main',
      incarnation: new Uint8Array(16).fill(1),
      watermark: 1n,
      complete: true,
      entries: [[300n, 'city']],
    }]);
    // One id-keyed row: map1 { bin[LE(300) = 0x2c 0x01]: 7 }.
    const record = new Uint8Array([0x81, 0xc4, 0x02, 0x2c, 0x01, 0x07]);
    const response = {
      id: 1,
      results: { r: { records: [record] } },
      execution_plan: [],
      execution_time_us: 0,
    } as unknown as BatchResponse;
    const out = await deinternRecords(cache, 'app', response, ['main']);
    expect(out.results['r']?.records).toEqual([{ city: 7 }]);
  });

  it('keeps a field called __proto__ in the row and out of its prototype', async () => {
    const cache = new DictionaryCache();
    cache.applySnapshots([{
      database: 'app',
      repo: 'main',
      incarnation: new Uint8Array(16).fill(1),
      watermark: 1n,
      complete: true,
      entries: [[1n, '__proto__'], [2n, 'role']],
    }]);
    // map1 { bin[1]: map1 { bin[2]: true } }.
    const record = new Uint8Array([0x81, 0xc4, 0x01, 0x01, 0x81, 0xc4, 0x01, 0x02, 0xc3]);
    const response = {
      id: 1,
      results: { r: { records: [record] } },
      execution_plan: [],
      execution_time_us: 0,
    } as unknown as BatchResponse;
    const out = await deinternRecords(cache, 'app', response, ['main']);
    const row = out.results['r']?.records[0] as Record<string, unknown>;
    expect(Object.getPrototypeOf(row)).toBe(Object.prototype);
    expect(Object.keys(row)).toEqual(['__proto__']);
    expect(row['role']).toBeUndefined();
  });
});
