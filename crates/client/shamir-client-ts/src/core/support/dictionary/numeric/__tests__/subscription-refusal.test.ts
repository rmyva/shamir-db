/** A live subscription may not be lowered with a name no record has yet. */

import { describe, expect, it } from 'vitest';
import { DictionaryCache } from '../../dictionary-cache.js';
import { Query } from '../../../../builders/read/query.js';
import { filter } from '../../../../builders/read/filter.js';
import { subscribe } from '../../../../builders/stream/subscribe.js';
import { Batch } from '../../../../builders/write/batch.js';
import { ShamirDbError } from '../../../errors.js';
import { NumericSession } from '../session.js';
import { fakeServer } from './fixtures.js';

/** Knows `name`; registering needs a permission the caller lacks. */
function readOnlyServer() {
  const server = fakeServer(['name']);
  server.touch = async () => {
    throw new ShamirDbError('permission_denied', 'no');
  };
  return server;
}

const request = (batch: object) => ({ op: 'execute', query_version: 5, db: 'app', batch });

async function refused(entry: object): Promise<{ error: unknown; sent: boolean }> {
  const session = new NumericSession(new DictionaryCache(), readOnlyServer());
  let sent = false;
  const batch = Batch.create(1).add('watch', entry as never).build();
  const error = await session.send(request(batch), async () => {
    sent = true;
    return { kind: 'batch', response: { results: {} } };
  }).then(() => undefined, (e: unknown) => e);
  return { error, sent };
}

describe('subscription over a never-written field', () => {
  it.each([
    ['source filter', subscribe({ table: 't', where: filter.eq('status', 'paid') })],
    ['negation', subscribe({ table: 't', where: filter.notExists('status') })],
    ['resumed from a version', subscribe({ table: 't', where: filter.eq('status', 'paid') }, { fromVersion: 3 })],
    ['delivered batch', subscribe({
      table: 't',
      handle: (b) => b.add('r', Query.from('t').where(filter.ne('status', 'paid')).build()),
    })],
  ])('is refused before it is sent: %s', async (_name, entry) => {
    const { error, sent } = await refused(entry);
    expect(error).toMatchObject({ code: 'unknown_field', field: 'status' });
    expect(String(error)).toContain('no record has it');
    expect(sent).toBe(false);
  });

  it('keeps a filter on a known field and a read of an unknown one', async () => {
    for (const entry of [
      subscribe({ table: 't', where: filter.eq('name', 'a') }),
      Query.from('t').where(filter.eq('status', 'paid')).build(),
    ]) {
      expect(await refused(entry)).toEqual({ error: undefined, sent: true });
    }
  });
});
