/**
 * End-to-end tests — the numeric dictionary cache against a live
 * shamir-server (the replacement of the legacy interner-ops protocol).
 *
 * Port 13762 — distinct from e2e.test.ts (13760) and
 * e2e-subscriptions.test.ts (13761) so vitest parallel workers can run
 * simultaneously.
 *
 * Tests cover the numeric dictionary path (FK1-D):
 *   1. Writing with new field spellings mints ids (op-61 touch) and the
 *      delivered cache resolves them.
 *   2. A second touch of the same spellings keeps the SAME ids.
 *   3. Reads keep the delivered watermark from regressing.
 *   4. A mixed known + unknown touch resolves all spellings.
 */

import { describe, it, expect, beforeAll, afterAll } from 'vitest';

import type { ShamirClient, WireValue } from '../../index.js';
import { Batch, Query, write } from '../../index.js';
import {
  SERVER_BIN,
  SERVER_AVAILABLE,
  HOST,
  startServer,
  connectAdmin,
  setupDb,
} from '../e2e-harness.js';
import type { ServerHandle } from '../e2e-harness.js';

// ---------------------------------------------------------------------------
// Touch helper: the same public write path the client uses (`executeWithTouch`
// pre-touches missing spellings via op 61 and merges the minted ids into the
// delivered cache), returning the resolved name -> FieldId map.
// ---------------------------------------------------------------------------

let touchSeq = 0;

async function touchFields(
  client: ShamirClient,
  db: string,
  names: readonly string[],
): Promise<Map<string, bigint>> {
  // A fresh row id per call: a repeated touch must not collide on the key.
  const row: Record<string, WireValue> = { id: `touch-${++touchSeq}-${names.join('-')}` };
  for (const name of names) row[name] = 0;
  await client.db(db).run(write.insert('items', [row]));
  const map = client.dictionaries.fieldMap(db, 'main');
  const out = new Map<string, bigint>();
  for (const name of names) {
    const id = map?.getId(name);
    if (id !== undefined) out.set(name, id);
  }
  return out;
}

describe.skipIf(!SERVER_AVAILABLE)(
  'e2e dictionary cache (requires release binary)',
  () => {
    let server: ServerHandle | null = null;
    let client: ShamirClient | null = null;

    beforeAll(async () => {
      server = await startServer();
      try {
        client = await connectAdmin(HOST, server.port);
      } catch (e) {
        console.error('[e2e-interner] connection failed. Server logs:\n' + server.logs());
        throw e;
      }
    }, 60_000);

    afterAll(async () => {
      if (client) {
        try { await client.close(); } catch { /* ok */ }
        client = null;
      }
      if (server) {
        await server.stop();
        server = null;
      }
    }, 15_000);

    // 1. Cold client: touching new spellings populates the delivered cache;
    //    subsequent writes resolve through it.
    it('cold client: touching new spellings populates the delivered cache', async () => {
      const db = await setupDb(client!, 'cold');

      // Before the touch, the new spellings must not be cached.
      const before = client!.dictionaries.fieldMap(db, 'main');
      expect(before?.getId('score')).toBeUndefined();
      expect(before?.getId('label')).toBeUndefined();

      // Mint fields via the public touch path — this populates the cache.
      const touched = await touchFields(client!, db, ['score', 'label']);
      expect(touched.size).toBe(2);

      // The delivered dictionary must exist after the touch.
      expect(client!.dictionaries.incarnationOf(db, 'main')).toBeDefined();

      // Bidirectional lookups must work for all touched fields.
      const fm = client!.dictionaries.fieldMap(db, 'main');
      const scoreId = fm?.getId('score');
      expect(scoreId).toBeDefined();
      expect(fm?.getName(scoreId!)).toBe('score');
    });

    // 2. Touch: mints new field names and their ids land in the cache.
    it('touching new field names mints ids and populates the cache', async () => {
      const db = await setupDb(client!, 'touch');

      // Touch three field names — server will mint ids and return them.
      const result = await touchFields(client!, db, ['alpha', 'beta', 'gamma']);

      expect(result.size).toBe(3);
      expect(result.has('alpha')).toBe(true);
      expect(result.has('beta')).toBe(true);
      expect(result.has('gamma')).toBe(true);

      // All ids must be positive bigints.
      for (const [, id] of result) {
        expect(id).toBeTypeOf('bigint');
        expect(id > 0n).toBe(true);
      }

      // Cache must reflect the new ids.
      const fm = client!.dictionaries.fieldMap(db, 'main');
      expect(fm?.getId('alpha')).toBe(result.get('alpha'));
      expect(fm?.getId('beta')).toBe(result.get('beta'));
      expect(fm?.getId('gamma')).toBe(result.get('gamma'));

      // Reverse lookup must work.
      expect(fm?.getName(result.get('alpha')!)).toBe('alpha');
      expect(fm?.getName(result.get('beta')!)).toBe('beta');
      expect(fm?.getName(result.get('gamma')!)).toBe('gamma');
    });

    // 3. Touch is idempotent: second call returns the same cached ids.
    it('touch is idempotent — returns the same ids on second call', async () => {
      const db = await setupDb(client!, 'touch_idem');

      // First call: mint.
      const first = await touchFields(client!, db, ['field_x', 'field_y']);
      expect(first.size).toBe(2);

      // Second call: all names already cached.
      const second = await touchFields(client!, db, ['field_x', 'field_y']);
      expect(second.size).toBe(2);

      // Ids must be the same across both calls (stable, monotonic).
      expect(second.get('field_x')).toBe(first.get('field_x'));
      expect(second.get('field_y')).toBe(first.get('field_y'));
    });

    // 4. Wire integration: a read execute after the cache is warmed keeps
    //    the delivered watermark from regressing.
    it('a read execute after the cache is warmed keeps the watermark', async () => {
      const db = await setupDb(client!, 'epochs');

      // Warm the cache via the public touch path.
      await touchFields(client!, db, ['col_a', 'col_b']);

      // A touch never raises the delivered watermark (it may stay 0 for a
      // repo whose dictionary was empty when it was learned).
      const watermarkBefore = client!.dictionaries.watermarkOf(db, 'main');
      expect(watermarkBefore).toBeDefined();

      // A subsequent read execute must keep the delivered watermark from
      // regressing (the watermark is the numeric replacement of the epoch).
      await Batch.create('read1')
        .add('q', Query.from('items'))
        .execute(client!, db);

      expect(client!.dictionaries.watermarkOf(db, 'main')).toBeGreaterThanOrEqual(
        watermarkBefore!,
      );
    });

    // 5. Id stability: touching the same names again returns the SAME ids —
    //    the server is the authority and never reassigns ids.
    it('touching the same names again returns the same ids', async () => {
      const db = await setupDb(client!, 'miss');

      // Mint some fields.
      const original = await touchFields(client!, db, ['miss_a', 'miss_b']);
      expect(original.size).toBe(2);

      const refetched = await touchFields(client!, db, ['miss_a', 'miss_b']);
      expect(refetched.get('miss_a')).toBe(original.get('miss_a'));
      expect(refetched.get('miss_b')).toBe(original.get('miss_b'));
    });

    // 6. Partial cache miss: mixed known + unknown fields in one touch.
    it('touch handles partial cache miss (some known, some new)', async () => {
      const db = await setupDb(client!, 'partial');

      // Mint the first batch.
      const first = await touchFields(client!, db, ['p_known']);
      expect(first.has('p_known')).toBe(true);

      // Second call with a mix: 'p_known' is cached, 'p_new' is not.
      const result = await touchFields(client!, db, ['p_known', 'p_new']);
      expect(result.size).toBe(2);
      expect(result.get('p_known')).toBe(first.get('p_known')); // stable id
      expect(result.has('p_new')).toBe(true);
      expect(result.get('p_new')! > 0n).toBe(true);
    });
  },
);

// Always-passing describe so vitest doesn't fail if the server is absent.
describe('e2e-interner.test skip reason', () => {
  it('reports why the e2e-interner test was skipped', () => {
    if (SERVER_AVAILABLE) {
      expect(true).toBe(true);
    } else {
      console.warn(
        `[e2e-interner.test] SKIPPED — server binary not found at:\n  ${SERVER_BIN}\n` +
          'Run `cargo build --release -p shamir-server` first.',
      );
      expect(SERVER_AVAILABLE).toBe(false);
    }
  });
});
