/** `read_log`, `read_audit` and `server_metrics`: what the builders make, down to the bytes the Rust codec asserts. */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import type { ObserveOp, ReadAuditRequest, ReadLogRequest, ServerMetricsRequest } from '../../../../types/access/observe.js';
import { lowerDbRequest } from '../../../../support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { sliceCodec } from '../../../../support/wire-dict/adapters/slice-codec.js';
import { REQUEST_DEPTH_BUDGET } from '../../../../support/wire-dict/primitives/slice-depth.js';
import { WireWriter } from '../../../../support/wire-dict/primitives/writer.js';
import { Batch } from '../../../write/batch.js';
import { readAudit, readLog, serverMetrics } from '../wire.js';

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as { name: string; hex: string }[];

const vector = (name: string): string => vectors.find((row) => row.name === name)!.hex;

/** The bytes of `op` in the batch the client sends. */
function bytesOf(op: ObserveOp): string {
  const batch = Batch.create().add('a', op).build();
  const lowered = lowerDbRequest({ op: 'execute', query_version: 5, db: 'app', batch }) as unknown as {
    batch: { queries: Record<string, { op: unknown }> };
  };
  const writer = new WireWriter();
  sliceCodec().write(writer, 'BatchOp', lowered.batch.queries['0']!.op, REQUEST_DEPTH_BUDGET);
  return Buffer.from(writer.finish()).toString('hex');
}

const from = 1_700_000_000_000_000_000n;
const times = { from_time_ns: from, through_time_ns: from + 60_000_000_000n };

describe('the bytes of the operations', () => {
  it.each<[name: string, op: ObserveOp, hex: string]>([
    ['read_log with every member', readLog({
      source: 'file', min_level: 'warn', target_prefix: 'shamir_server', substring: 'refused', ...times,
      limit: 50, continuation: 'AQID',
    }), `815f${vector('read-log-req-full')}`],
    ['read_log of the newest lines', readLog(), `815f${vector('read-log-req-empty')}`],
    ['read_log with a limit', readLog({ limit: 50 }), vector('batch-op-read-log')],
    ['read_audit with every member', readAudit({
      ...times, user: 'alice', event: 'alter_repo', result: 'ok', limit: 50, continuation: 'AQID',
    }), `8160${vector('read-audit-req-full')}`],
    ['read_audit of a user', readAudit({ user: 'alice' }), vector('batch-op-read-audit')],
    ['server_metrics with every member', serverMetrics({ name_prefix: 'shamir_', limit: 50 }),
      `8161${vector('server-metrics-req-full')}`],
    ['server_metrics by prefix', serverMetrics({ name_prefix: 'shamir_' }), vector('batch-op-server-metrics')],
  ])('%s', (_name, op, hex) => {
    expect(bytesOf(op)).toBe(hex);
  });
});

describe('the builders', () => {
  it('mark the operation and leave out what is undefined', () => {
    expect(readLog()).toStrictEqual({ read_log: true });
    expect(readLog({ source: undefined, limit: 1 })).toStrictEqual({ read_log: true, limit: 1 });
    expect(readAudit({})).toStrictEqual({ read_audit: true });
    expect(serverMetrics()).toStrictEqual({ server_metrics: true });
  });

  it('take a time as a safe number too', () => {
    expect(readLog({ from_time_ns: 0, through_time_ns: (1n << 64n) - 1n }))
      .toStrictEqual({ read_log: true, from_time_ns: 0, through_time_ns: (1n << 64n) - 1n });
  });

  it('measure a filter in bytes', () => {
    expect(readLog({ substring: 'a'.repeat(1024) }).substring).toHaveLength(1024);
    for (const long of ['a'.repeat(1025), 'é'.repeat(513)]) {
      expect(() => readLog({ substring: long })).toThrow(RangeError);
      expect(() => readLog({ target_prefix: long })).toThrow(RangeError);
      expect(() => readAudit({ user: long })).toThrow(RangeError);
      expect(() => readAudit({ event: long })).toThrow(RangeError);
      expect(() => readAudit({ result: long })).toThrow(RangeError);
      expect(() => serverMetrics({ name_prefix: long })).toThrow(RangeError);
    }
    // A continuation is no filter: whatever the server gave goes back.
    expect(readLog({ continuation: 'A'.repeat(5000) }).continuation).toHaveLength(5000);
  });

  it.each([0, -1, 1.5, 0x1_0000_0000, NaN])('refuse the limit %s', (limit) => {
    expect(() => readLog({ limit })).toThrow(RangeError);
    expect(() => readAudit({ limit })).toThrow(RangeError);
    expect(() => serverMetrics({ limit })).toThrow(RangeError);
  });

  // A time in nanoseconds of today is no exact `number`.
  it.each([-1, 0.5, Date.UTC(2026, 0) * 1e6, -1n, 1n << 64n])('refuse the time %s', (time) => {
    expect(() => readLog({ from_time_ns: time })).toThrow(RangeError);
    expect(() => readAudit({ through_time_ns: time })).toThrow(RangeError);
  });

  it.each<[what: string, request: unknown]>([
    ['another source', { source: 'journal' }],
    ['another level', { min_level: 'fatal' }],
    ['a level in capitals', { min_level: 'WARN' }],
    ['null for a filter', { substring: null }],
    ['a time as text', { from_time_ns: '1' }],
    ['a limit as bigint', { limit: 5n }],
    ['a continuation that is no text', { continuation: 7 }],
    // It would be lost, and more lines would come than were asked for.
    ['a member that does not exist', { level: 'warn' }],
    ['no object', 'warn'],
    ['null', null],
    ['a list', []],
  ])('refuse %s', (_what, request) => {
    expect(() => readLog(request as ReadLogRequest)).toThrow(TypeError);
  });

  it('refuse the members of each other', () => {
    expect(() => readAudit({ min_level: 'warn' } as ReadAuditRequest)).toThrow('read_audit has no member min_level');
    expect(() => serverMetrics({ continuation: 'x' } as ServerMetricsRequest)).toThrow(TypeError);
  });
});
