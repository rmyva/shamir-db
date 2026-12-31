/**
 * Bytes of literals. `one_of` members of the ordinary schema operations are
 * `DVal` literals: the server reads a map in one keyed by field ids, never by
 * names. A `null` for an optional value is the value null, not a missing one.
 */

import { describe, expect, it } from 'vitest';

import '../../../../../root/request.js';
import { WireWriter } from '../../../../../primitives/writer.js';
import { sliceCodec } from '../../../../slice-codec.js';
import { BridgeUnsupportedError, lowerDbRequest } from '../db-bridge.js';
import { addSchemaRule, createTable, field, setTableSchema } from '../../../../../../../builders/ddl/index.js';
import { migrationFloat as float } from '../../../../../../../builders/admin/schema-migration/model/float.js';
import { Query } from '../../../../../../../builders/read/query.js';
import * as select from '../../../../../../../builders/read/select.js';
import { DictionaryCache, RepoDictionaryScope } from '../../../../../../dictionary/dictionary-cache.js';

import type { SelectItem } from '../../../../../../../types/read/query.js';
import type { BridgeDictionary } from '../lower-schema.js';

const hex = (bytes: Uint8Array): string => Buffer.from(bytes).toString('hex');

/** `b = 7`, `a = 6`, `tags = 3`, `score = 8`, `settings = 9`. */
function scope(): BridgeDictionary {
  const cache = new DictionaryCache();
  cache.applySnapshots([
    {
      database: 'db',
      repo: 'main',
      incarnation: new Uint8Array(16),
      watermark: 9n,
      complete: true,
      entries: [
        [3n, 'tags'],
        [6n, 'a'],
        [7n, 'b'],
        [8n, 'score'],
        [9n, 'settings'],
      ],
    },
  ]);
  return new RepoDictionaryScope(cache, 'db', 'main') as unknown as BridgeDictionary;
}

/** `{b: 1, a: [true]}` as a `DVal` map: BIN field keys b = 7 and a = 6. */
const MAP_HEX = '82c4010701c4010691c3';

function encoded(type: string, op: object): string {
  const lowered = lowerDbRequest(
    { op: 'execute', query_version: 5, db: 'db', batch: { id: 1, queries: { s: op } } },
    { dictionary: scope() },
  ) as unknown as { batch: { queries: Record<string, { op: Record<string, unknown> }> } };
  const { variant: _variant, ...payload } = lowered.batch.queries['0']!.op;
  const writer = new WireWriter();
  sliceCodec().write(writer, type, payload, 64);
  return hex(writer.finish());
}

describe('bridge: one_of map literals', () => {
  const rule = () => field(['tags']).map().oneOf([{ b: 1, a: [true] }]).build();

  it('set_table_schema keys them by field id', () => {
    expect(encoded('SetTableSchemaOp', setTableSchema('t', [rule()]))).toContain(MAP_HEX);
  });

  it('add_schema_rule keys them by field id', () => {
    expect(encoded('AddSchemaRuleOp', addSchemaRule('t', rule()))).toContain(MAP_HEX);
  });

  it('create_table with a schema keys them by field id', () => {
    expect(encoded('CreateTableOp', createTable('t', { schema: [rule()] }))).toContain(MAP_HEX);
  });

  it('refuses an object that would be sent as an empty map', () => {
    for (const member of [new Date(0), new Set([1]), new Map([['a', 1]])]) {
      const odd = field(['tags']).oneOf([member as never]).build();
      expect(() => encoded('AddSchemaRuleOp', addSchemaRule('t', odd))).toThrow(/plain objects/);
    }
  });
});

describe('bridge: literal document schema defaults', () => {
  it('refuses a literal document default in the actual lowering bridge', () => {
    const schema = setTableSchema('t', [field(['settings']).any().default({ theme: 'dark' }).build()]);
    expect(() => encoded('SetTableSchemaOp', schema)).toThrow(/literal document defaults are not supported/);
    expect(() => lowerDbRequest(
      { op: 'execute', query_version: 5, db: 'db', batch: { id: 1, queries: { s: schema } } },
      { dictionary: scope() },
    )).toThrowError(BridgeUnsupportedError);
    expect(() => encoded('AddSchemaRuleOp', addSchemaRule('t', field(['settings']).any().default({ theme: 'dark' }).build())))
      .toThrow(/literal document defaults are not supported.*no named document form/);
    expect(() => encoded('AddSchemaRuleOp', addSchemaRule('t', field(['score']).f64().default(float(5)).build())))
      .not.toThrow();
  });
});

describe('bridge: the value null', () => {
  it('is the default of a rule; without the member there is none', () => {
    const rule = (built: ReturnType<typeof field>) => encoded('AddSchemaRuleOp', addSchemaRule('t', built.build()));
    // `{path: [3], type: "any", default: null}`, member 12 with the variant 0.
    expect(rule(field(['tags']).any().default(null))).toContain('8300910301a3616e790c00');
    expect(rule(field(['tags']).any())).toContain('8200910301a3616e79');
    expect(rule(field(['tags']).any().default(undefined as never))).toContain('8200910301a3616e79');
  });

  it('is the input of an aggregate; without the member there is none', () => {
    const read = (item: SelectItem) => encoded('ReadQuery', Query.from('t').select([item]).build());
    // Member 2 of both, with the variant 0.
    expect(read({ ...select.count(), input: null })).toContain('810285000001010200030004c2');
    expect(read(select.count())).toContain('81028400000101030004c2');
    expect(read({ ...select.aggregateFn('f', null), input: null })).toContain('81048600a166010102000390040005c2');
    expect(read(select.aggregateFn('f', null))).toContain('81048500a16601010390040005c2');
  });
});
