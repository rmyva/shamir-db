/**
 * FG-1 e2e: u64 > i64::MAX round-trip + litU64 filter match.
 *
 * Primary scenario: the app writes exact `bigint` values (`u64::MAX`,
 * `i64::MAX + 1`). The TS lowerer keeps a `bigint` numeric, so the field
 * is stored as MessagePack `uint64` (`0xcf`) as NUMERIC_WIRE_SEMANTICS
 * prescribes. On read-back the value must come back as the same `bigint`
 * (strict equality, no `String` coercion), and `filter.eq` with
 * `litU64` must match through the real server pipeline.
 *
 * Legacy scenario (kept for old data): values written as decimal strings
 * round-trip as `msgpack str` bytes, in a separate table.
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient } from '../../index.js';
import { Batch, filter, write } from '../../index.js';
import {
  SERVER_AVAILABLE,
  HOST,
  startServer,
  connectAdmin,
  br,
  setupDb,
} from '../e2e-harness.js';
import type { ServerHandle } from '../e2e-harness.js';

const U64_MAX = (1n << 64n) - 1n;
const U64_MAX_MINUS_1 = U64_MAX - 1n;
const I64_MAX_PLUS_1 = 1n << 63n;

describe.skipIf(!SERVER_AVAILABLE)(
  'e2e u64>max round-trip + litU64 filter (requires release binary)',
  () => {
    let server: ServerHandle | null = null;
    let client: ShamirClient | null = null;
    let dbName: string;

    beforeAll(async () => {
      server = await startServer();
      client = await connectAdmin(HOST, server.port);
      dbName = await setupDb(client!, 'u64big', ['vals', 'vals_legacy']);

      // Numeric writes: bigint -> MessagePack uint64.
      await br(await Batch.create('ins-big')
        .add('ins-big1', write.insert('vals', { id: 'big1', n: U64_MAX }))
        .add('ins-big2', write.insert('vals', { id: 'big2', n: I64_MAX_PLUS_1 }))
        .add('ins-small', write.insert('vals', { id: 'small1', n: 42 }))
        .execute(client!, dbName));

      // Legacy writes: decimal strings -> msgpack str.
      await br(await Batch.create('ins-big-str')
        .add('ins-big1s', write.insert('vals_legacy', {
          id: 'big1s',
          n: U64_MAX.toString(),
        }))
        .add('ins-big2s', write.insert('vals_legacy', {
          id: 'big2s',
          n: I64_MAX_PLUS_1.toString(),
        }))
        .execute(client!, dbName));
    }, 60_000);

    afterAll(async () => {
      if (client) { try { await client.close(); } catch { /* ok */ } client = null; }
      if (server) { await server.stop(); server = null; }
    }, 15_000);

    it('reads u64::MAX back as the same bigint', async () => {
      const rows = await client!.db(dbName).query('vals')
        .where(filter.eq('id', 'big1')).rows();
      expect(rows.length).toBe(1);
      // Strict bigint equality: numeric, not a string with the same digits.
      expect(rows[0]!.n).toBe(U64_MAX);
    });

    it('Eq filter via litU64(u64::MAX) matches the stored number', async () => {
      const rows = await client!.db(dbName).query('vals')
        .where(filter.eq('n', filter.litU64(U64_MAX))).rows();
      expect(rows.map((r) => r.id)).toEqual(['big1']);
    });

    it('Eq filter via litU64(u64::MAX - 1) does NOT match', async () => {
      const rows = await client!.db(dbName).query('vals')
        .where(filter.eq('n', filter.litU64(U64_MAX_MINUS_1))).rows();
      expect(rows.length).toBe(0);
    });

    it('Eq filter via litU64 for i64::MAX+1 matches only that row', async () => {
      const rows = await client!.db(dbName).query('vals')
        .where(filter.eq('n', filter.litU64(I64_MAX_PLUS_1))).rows();
      expect(rows.length).toBe(1);
      expect(rows[0]!.id).toBe('big2');
      expect(rows[0]!.n).toBe(I64_MAX_PLUS_1);
    });

    it('litU64 with small value still works for normal Int fields', async () => {
      const rows = await client!.db(dbName).query('vals')
        .where(filter.eq('n', filter.litU64(42))).rows();
      expect(rows.map((r) => r.id)).toEqual(['small1']);
    });

    // --- Legacy: decimal-string writes (old data compatibility) ---

    it('legacy: reads u64::MAX string back losslessly', async () => {
      const rows = await client!.db(dbName).query('vals_legacy')
        .where(filter.eq('id', 'big1s')).rows();
      expect(rows.length).toBe(1);
      // The text survives the round-trip without corruption.
      expect(rows[0]!.n).toBe(U64_MAX.toString());
    });

    it('legacy: Eq filter via litU64 matches the stored decimal string', async () => {
      // litU64 lowers to the decimal text; Str-vs-Str compares as text.
      const rows = await client!.db(dbName).query('vals_legacy')
        .where(filter.eq('n', filter.litU64(U64_MAX))).rows();
      expect(rows.map((r) => r.id)).toEqual(['big1s']);
    });

    it('legacy: litU64 for the adjacent value does not match the string row', async () => {
      const rows = await client!.db(dbName).query('vals_legacy')
        .where(filter.eq('n', filter.litU64(U64_MAX_MINUS_1))).rows();
      expect(rows.length).toBe(0);
    });

    it('legacy: litU64 for i64::MAX+1 matches only that string row', async () => {
      const rows = await client!.db(dbName).query('vals_legacy')
        .where(filter.eq('n', filter.litU64(I64_MAX_PLUS_1))).rows();
      expect(rows.map((r) => r.id)).toEqual(['big2s']);
    });
  },
);
