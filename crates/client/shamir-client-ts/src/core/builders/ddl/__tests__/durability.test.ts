import { describe, it, expect } from 'vitest';
import { createRepo, alterRepo, describeRepo } from '../../admin/repo-admin/index.js';
import { WireWriter } from '../../../support/wire-dict/primitives/writer.js';
import { StrictReader } from '../../../support/wire-dict/primitives/reader.js';
import { SLICE_CODEC, sliceDepthBudget } from '../../../support/wire-dict/root/nested.js';

function encodeDecodeDurability(value: object): Record<string, unknown> {
  const writer = new WireWriter();
  SLICE_CODEC.write(writer, 'DurabilityOverride', value, sliceDepthBudget());
  return SLICE_CODEC.read(new StrictReader(writer.finish()), 'DurabilityOverride', sliceDepthBudget()) as Record<string, unknown>;
}

describe('repository durability builders', () => {
  it('emits sparse create and alter overrides losslessly', () => {
    const durability = { wal_commit: 'synced' as const, wal_retention_max_bytes: 9223372036854775808n, on_wal_retention_exceeded: 'declare_gap' as const, replication_serve: 'durable' as const };
    expect(createRepo('r', { durability }).durability?.wal_retention_max_bytes).toBe(9223372036854775808n);
    expect(alterRepo('r', durability).durability?.wal_retention_max_bytes).toBe(9223372036854775808n);
    expect(alterRepo('r', { replication_serve: 'completed_reseed' as const })).toEqual({ alter_repo: 'r', durability: { replication_serve: 'completed_reseed' } });
    expect(describeRepo('r')).toEqual({ describe_repo: 'r' });
  });

  it('normalizes and round trips all three limits through the real adapter', () => {
    const inputs = [1024, '18446744073709551615', 9223372036854775808n, 18446744073709551615n] as const;
    const keys = ['wal_retention_max_bytes', 'changelog_retention_max_age_secs', 'changelog_retention_max_bytes'] as const;
    for (const key of keys) {
      for (const input of inputs) {
        for (const built of [
          createRepo('r', { durability: { [key]: input } }),
          alterRepo('r', { [key]: input }),
        ]) {
          const expected = BigInt(input);
          expect(built.durability![key]).toBe(expected);
          expect(encodeDecodeDurability(built.durability!)[key]).toBe(expected);
        }
      }
    }
  });

  it('rejects invalid inputs for every u64 limit', () => {
    for (const key of ['wal_retention_max_bytes', 'changelog_retention_max_age_secs', 'changelog_retention_max_bytes'] as const) {
      for (const bad of [0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1, Infinity, '01', '+1', '1.0', '', '18446744073709551616', 0n, -1n, 18446744073709551616n]) {
        expect(() => createRepo('r', { durability: { [key]: bad } })).toThrow(RangeError);
      }
      // A plain JavaScript caller is not held by the types.
      expect(() => alterRepo('r', { [key]: true } as never)).toThrow(RangeError);
    }
  });
});
