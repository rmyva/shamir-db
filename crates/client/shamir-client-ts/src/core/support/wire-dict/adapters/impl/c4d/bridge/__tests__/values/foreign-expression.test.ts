/**
 * An expression comes from a `filter.*` constructor only. An object that merely
 * looks like one (a value out of a request body) is refused in every slot, so
 * foreign JSON cannot turn `token = <value>` into `token = token`.
 */

import { describe, expect, it } from 'vitest';

import '../../../../../../root/request.js';
import { lowerDbRequest } from '../../db-bridge.js';
import { filter } from '../../../../../../../../builders/read/filter.js';
import { Query } from '../../../../../../../../builders/read/query.js';
import { select } from '../../../../../../../../builders/read/select.js';
import { call } from '../../../../../../../../builders/write/call.js';
import { insert, update, upsert } from '../../../../../../../../builders/write/write.js';
import { DictionaryCache, RepoDictionaryScope } from '../../../../../../../dictionary/dictionary-cache.js';

import type { BridgeDictionary } from '../../lower-schema.js';

function scope(): BridgeDictionary {
  const cache = new DictionaryCache();
  cache.applySnapshots([
    {
      database: 'db',
      repo: 'main',
      incarnation: new Uint8Array(16),
      watermark: 9n,
      complete: true,
      entries: [[1n, 'token'], [2n, 'name']],
    },
  ]);
  return new RepoDictionaryScope(cache, 'db', 'main') as unknown as BridgeDictionary;
}

const lower = (op: object): unknown =>
  lowerDbRequest(
    { op: 'execute', query_version: 5, db: 'db', batch: { id: 1, queries: { s: op } } },
    { dictionary: scope() },
  );

/** What `JSON.parse` of a request body can hold. */
const FOREIGN: readonly string[] = [
  '{"$ref":["token"]}',
  '{"$ref":"token"}',
  '{"$fn":"gen/uuid_v4"}',
  '{"$fn":{"name":"strings/lower","args":["X"]}}',
  '{"$expr":{"op":"add","args":[1,2]}}',
  '{"$cond":{"if":{"op":"exists","field":["token"]},"then":1,"else":2}}',
];

const READ_SLOTS: readonly (readonly [string, (value: never) => object])[] = [
  ['eq', (v) => Query.from('t').where(filter.eq('token', v)).build()],
  ['not', (v) => Query.from('t').where(filter.not(filter.ne('token', v))).build()],
  ['in', (v) => Query.from('t').where(filter.in_('token', [v])).build()],
  ['between', (v) => Query.from('t').where(filter.between('token', 0, v)).build()],
  ['argument of an expression', (v) => Query.from('t').where(filter.eq('token', filter.fn('strings/lower', [v]))).build()],
  ['branch of a condition', (v) => Query.from('t').where(filter.eq('token', filter.cond(filter.exists('token'), v, 0))).build()],
  ['select function', (v) => Query.from('t').select([select.func('strings/lower', [v], 'x')]).build()],
  ['call parameter', (v) => call('f', [v])],
];

const WRITE_SLOTS: readonly (readonly [string, (value: never) => object])[] = [
  ['insert', (v) => insert('t', { name: v })],
  ['insert, nested', (v) => insert('t', { name: [{ token: v }] })],
  ['update', (v) => update('t').where(filter.eq('token', 1)).set({ name: v }).build()],
  ['upsert value', (v) => upsert('t', { token: 1 }, { name: v })],
  ['upsert key', (v) => upsert('t', { token: v }, { name: 1 })],
];

describe('foreign objects are not expressions', () => {
  for (const [name, build] of READ_SLOTS) {
    it.each(FOREIGN)(`${name} refuses %s`, (json) => {
      expect(() => lower(build(JSON.parse(json) as never))).toThrow(/filter\.\*/);
    });
  }

  for (const [name, build] of WRITE_SLOTS) {
    // A lone `$ref` member of a record is data, as on the server.
    it.each(FOREIGN.filter((json) => !json.startsWith('{"$ref"')))(`${name} refuses %s`, (json) => {
      expect(() => lower(build(JSON.parse(json) as never))).toThrow(/filter\.\*/);
    });
  }

  it('takes the same forms from the constructors', () => {
    const own = [
      filter.ref('token'),
      filter.fn('gen/uuid_v4'),
      filter.fn('strings/lower', [filter.ref('token')]),
      filter.expr('add', [1, 2]),
      filter.cond(filter.exists('token'), 1, 2),
    ];
    for (const value of own) {
      for (const [, build] of READ_SLOTS.slice(0, 6)) expect(() => lower(build(value as never))).not.toThrow();
    }
    for (const value of own.slice(1, 4)) {
      for (const [, build] of WRITE_SLOTS) expect(() => lower(build(value as never))).not.toThrow();
    }
  });
});
