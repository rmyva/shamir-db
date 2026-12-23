/**
 * Options of the server that the builders must carry onto the numeric wire:
 * `on_conflict`, the tree-wide limits, 64-bit `as_of` versions, a paused
 * subscription and index request ids.
 */

import { describe, it, expect } from 'vitest';
import { encode, decode } from '@msgpack/msgpack';
import { insert } from '../write.js';
import { Batch } from '../batch.js';
import { Query, atVersion } from '../../read/query.js';
import { subscription } from '../../stream/replication.js';
import { renameIndex } from '../../ddl/ddl-index.js';
import { DictionaryCache } from '../../../support/dictionary/dictionary-cache.js';
import { lowerForWire } from '../../../support/dictionary/numeric/executor.js';
import { encodeDbRequest, decodeDbRequest } from '../../../support/wire-dict/root/request.js';

const cache = new DictionaryCache();
cache.applySnapshots([{
  database: 'app',
  repo: 'main',
  incarnation: new Uint8Array(16).fill(1),
  watermark: 2n,
  complete: true,
  entries: [[1n, 'name'], [2n, 'kind']],
}]);

/** The batch as the server decodes it. */
function onWire(batch: object): any {
  const request = lowerForWire(cache, { op: 'execute', query_version: 5, db: 'app', batch });
  return (decodeDbRequest(encodeDbRequest(request as never)) as any).batch;
}

describe('insert.onConflictSelect', () => {
  it('emits exactly {target, action:"select"} and keeps the rows on values', () => {
    const op = insert('tags', [{ name: 'gold' }]).onConflictSelect(['name']);
    expect(op).toEqual({
      insert_into: 'tags',
      values: [{ name: 'gold' }],
      on_conflict: { target: ['name'], action: 'select' },
    });
  });

  it('without the call the op keeps its shape, byte for byte', () => {
    const op = insert('users', { name: 'Alice' });
    expect(op).toEqual({ insert_into: 'users', values: [{ name: 'Alice' }] });
    expect(encode(op)).toEqual(encode({ insert_into: 'users', values: [{ name: 'Alice' }] }));
    expect(decode(encode(op))).not.toHaveProperty('on_conflict');
  });

  it('refuses an empty, blank or repeated target', () => {
    const op = insert('tags', [{ name: 'x' }]);
    expect(() => op.onConflictSelect([])).toThrow(/non-empty/);
    expect(() => op.onConflictSelect([''])).toThrow(TypeError);
    expect(() => op.onConflictSelect(['name', 'name'])).toThrow(/duplicate target field 'name'/);
    expect(op).not.toHaveProperty('on_conflict');
  });

  it('target names reach the server as one-segment field-id paths', () => {
    const batch = onWire(Batch.create()
      .add('i', insert('tags', [{ name: 'gold', kind: 'm' }]).onConflictSelect(['name', 'kind']))
      .build());
    const conflict = batch.queries['0'].op.on_conflict;
    expect(conflict.action).toBe('select');
    expect(conflict.target.map((path: unknown[]) => path.map((id) => BigInt(id as number)))).toEqual([[1n], [2n]]);
  });
});

describe('options that reach the wire', () => {
  it('the four tree-wide limits', () => {
    const bounds = { max_total_queries: 7, max_total_work: 8, max_page_size: 9, max_offset: 10 };
    const built = Batch.create().add('r', Query.from('tags')).limits(bounds).build();
    expect(built.limits).toMatchObject(bounds);
    expect(onWire(built).limits).toMatchObject(bounds);
  });

  it('a 64-bit as_of version, and no silently rounded number', () => {
    const version = 2n ** 62n + 5n;
    const batch = onWire(Batch.create().add('r', Query.from('tags').asOfVersion(version)).build());
    const at = batch.queries['0'].op.temporal.at;
    expect(at).toEqual({ variant: 'version', 0: version });
    expect(() => atVersion(2 ** 60)).toThrow(/safe integer/);
  });

  it('a paused subscription and an index request id', () => {
    const paused = subscription('s', { upstream: 'u', publication: 'p', profile: 'f', paused: true });
    const renamed = renameIndex('t', 'a', 'b', { requestId: '8C2kCzsB2fJy9MiZos1mS' });
    expect(paused.paused).toBe(true);
    const batch = onWire(Batch.create().add('s', paused).add('r', renamed).build());
    expect(batch.queries['0'].op.paused).toBe(true);
    expect(batch.queries['1'].op.request_id).toBe('8C2kCzsB2fJy9MiZos1mS');
  });
});
