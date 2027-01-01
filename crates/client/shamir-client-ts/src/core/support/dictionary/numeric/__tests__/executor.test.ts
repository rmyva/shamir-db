/** `createNumericExecutor` over a transport that speaks only numeric bytes. */

import { describe, expect, it } from 'vitest';
import { createNumericExecutor, decodeReplResponse, encodeReplRequest } from '../../../../../numeric.js';
import { migrationFloat as float } from '../../../../builders/admin/schema-migration/model/float.js';
import { filter } from '../../../../builders/read/filter.js';
import { Batch } from '../../../../builders/write/batch.js';
import { Query } from '../../../../builders/read/query.js';
import * as select from '../../../../builders/read/select.js';
import { insert, upsert } from '../../../../builders/write/write.js';
import { sliceCodec } from '../../../wire-dict/adapters/slice-codec.js';
import { StrictReader } from '../../../wire-dict/primitives/reader.js';
import { WireWriter } from '../../../wire-dict/primitives/writer.js';
import { REQUEST_DEPTH_BUDGET } from '../../../wire-dict/primitives/slice-depth.js';
import { encodeDbResponse } from '../../../wire-dict/root/response.js';
import { INC, cacheWith } from './fixtures.js';

const response = (records: unknown[]) => encodeDbResponse({
  kind: 'batch',
  response: { id: 0, results: { 0: { records } }, execution_plan: [], execution_time_us: 0 },
} as never);

describe('createNumericExecutor', () => {
  it('learns the dictionary, sends a BatchRequest and names the rows', async () => {
    const seen: string[] = [];
    const executor = createNumericExecutor({
      async execute(_db, bytes) {
        const batch = sliceCodec().read(new StrictReader(bytes), 'BatchRequest', REQUEST_DEPTH_BUDGET) as any;
        const op = batch.queries['0'].op;
        seen.push(op.variant);
        if (op.variant === 'interner_dump') {
          return response([{ typedReply: 21, '0': 60, '1': INC, '2': 1n, '3': [[1n, 'age']] }]);
        }
        return response([{ rowKind: 'full', value: { entries: [{ key: 1n, value: 30 }] } }]);
      },
    });
    const reply = await executor.execute('app', {
      id: 'mine',
      queries: { r: { from: 'users', where: { op: 'eq', field: ['age'], value: 30 } } },
    });
    expect(seen).toEqual(['interner_dump', 'from']);
    expect(reply.id).toBe('mine');
    expect(reply.results['r']?.records).toEqual([{ age: 30 }]);
  });

  it('refuses a grouping label collision without sending the batch', async () => {
    let sent = 0;
    const executor = createNumericExecutor({
      async execute() {
        sent += 1;
        return response([]);
      },
    }, cacheWith(['address', 'city']));
    const query = Query.from('users').select([select.countAll('city')]).groupBy(['address', 'city']).build();
    await expect(executor.execute('app', Batch.create().add('grouped', query).build())).rejects.toMatchObject({
      name: 'WireStrictError', kind: 'invalid-shape',
    });
    expect(sent).toBe(0);
  });

  it('an error reply is thrown with its code', async () => {
    const executor = createNumericExecutor({
      execute: async () => encodeDbResponse({ kind: 'error', code: 'access_denied' } as never),
    });
    await expect(executor.execute('app', { id: 1, queries: {} })).rejects.toThrow('access_denied');
  });
});

describe('a batch the lowering refuses', () => {
  it('is a validation error and the batch is not sent', async () => {
    let sent = 0;
    const executor = createNumericExecutor({
      // Only the dictionary dump reaches the transport.
      async execute() {
        sent += 1;
        return response([{ typedReply: 21, '0': 60, '1': INC, '2': 1n, '3': [[1n, 'age']] }]);
      },
    });
    const where = filter.eq('age', filter.queryRef('@gone', '[0].id'));
    // Joined by hand: `Batch.build` would refuse this reference itself.
    const batch = { id: 1, queries: { r: Query.from('users').where(where).build() } };
    await expect(executor.execute('app', batch)).rejects.toMatchObject({ code: 'validation' });
    expect(sent).toBe(1);
  });

  const missing = undefined as never;
  const copiedFloat = Object.assign(Object.create(Object.getPrototypeOf(float(5)) as object), { value: 5 }) as never;

  it.each<[what: string, write: object, reason: RegExp, dumps: number]>([
    ['a missing record', insert('users', [{ age: 1 }, missing]), /a required member cannot be undefined/, 0],
    ['a record that is no plain object', insert('users', new Date(0) as never), /plain objects only/, 0],
    ['a missing value in a key', upsert('users', { age: missing }, { age: 1 }), /a required member cannot be undefined/, 0],
    ['a copied float', upsert('users', { age: 1 }, { age: copiedFloat }), /call float after copying/, 1],
  ])('says why to a client that has no dictionary yet: %s', async (_, write, reason, dumps) => {
    let sent = 0;
    const executor = createNumericExecutor({
      async execute() {
        sent += 1;
        return response([{ typedReply: 21, '0': 60, '1': INC, '2': 1n, '3': [[1n, 'age']] }]);
      },
    });
    await expect(executor.execute('app', { id: 1, queries: { w: write } })).rejects.toMatchObject({
      code: 'validation', detail: expect.stringMatching(reason),
    });
    expect(sent).toBe(dumps);
  });
});

describe('replication codecs', () => {
  it('encodes a bare ReplRequest and decodes a bare ReplResponse', () => {
    const request = { variant: 'hello', proto_ver: 2, node_id: 'f1' };
    const reader = new StrictReader(encodeReplRequest(request));
    expect(sliceCodec().read(reader, 'ReplRequest', REQUEST_DEPTH_BUDGET)).toMatchObject(request);
    const writer = new WireWriter();
    sliceCodec().write(writer, 'ReplResponse', { variant: 'error', leader_epoch: 1, fault_code: 3 }, 8);
    expect(decodeReplResponse(writer.finish())).toMatchObject({ variant: 'error' });
  });
});
