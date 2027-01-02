/**
 * `named_vectors.json`: named requests and replies with the bytes the client
 * makes of them, for the readers of the named form in Rust and Go. On a
 * difference the new file is written to `NAMED_VECTORS_OUT`.
 */

import { readFileSync, writeFileSync } from 'node:fs';
import { beforeAll, describe, expect, it } from 'vitest';
import { migrationFloat as float } from '../../../../builders/admin/schema-migration/model/float.js';
import {
  fromNamedReply, NamedFormError, toNamedRequest, type RootRequest,
} from '../../../../builders/named/index.js';
import { expression } from '../../../../builders/read/expression.js';
import { filter } from '../../../../builders/read/filter.js';
import { ShamirDbError } from '../../../errors.js';
import { DictionaryFieldError } from '../../dictionary-cache.js';
import { hexOf, requestBytes, requestRow, type NamedCase, type Row } from './build-row.js';
import { admin } from './cases/admin.js';
import { ddl } from './cases/ddl.js';
import { reads } from './cases/reads.js';
import { refused } from './cases/refused.js';
import { roots } from './cases/roots.js';
import { values } from './cases/values.js';
import { writes } from './cases/writes.js';
import { requestCoverage } from './coverage.js';
import { answerTo, refusalOf, replyCases, replyCoverage, replyRow } from './replies.js';
import { asWritten, expectedFrom } from './support/allowed.js';
import { dictionariesJson } from './support/dictionaries.js';
import { sendRegistering } from './support/names.js';
import { UNSENDABLE } from './support/unsendable.js';
import { visible } from './support/visible.js';
import { tag, untag, type Place } from './tags.js';

const CORPUS = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/named_vectors.json',
  import.meta.url,
);

const cases: readonly NamedCase[] = [...roots, ...ddl, ...admin, ...reads, ...writes, ...values];
const replies = replyCases();

/** The request of the row `name`. */
async function requestNamed(name: string): Promise<object> {
  const found = cases.find((testCase) => testCase.name === name);
  if (found === undefined) throw new Error(`there is no request row ${name}`);
  return found.request();
}

/** Through the text of the file and back. */
const reread = (value: unknown, place: Place): unknown =>
  untag(JSON.parse(JSON.stringify(tag(value, place))), place);

/** Why the client does not send a named request; `undefined` when it does. */
async function refusal(named: unknown): Promise<unknown> {
  try {
    await sendRegistering(untag(named, 'form') as object);
    return undefined;
  } catch (error) {
    return error;
  }
}

/** The form is refused, not a name that is missing in a dictionary. */
function expectRefusedForm(error: unknown): void {
  expect(error).toBeInstanceOf(Error);
  expect(error).not.toBeInstanceOf(DictionaryFieldError);
  expect(error).not.toBeInstanceOf(ShamirDbError);
}

describe('named vectors', () => {
  const rows: Row[] = [];
  const broken: string[] = [];

  beforeAll(async () => {
    const add = async (name: string, row: () => Promise<Row>): Promise<void> => {
      try {
        rows.push(await row());
      } catch (error) {
        broken.push(`${name}: ${String(error)}`);
      }
    };
    for (const testCase of cases) await add(testCase.name, () => requestRow(testCase));
    for (const reply of replies) await add(reply.name, async () => replyRow(reply, await requestNamed(reply.answers)));
    for (const { name, named, place, ts } of refused) {
      rows.push({ name, kind: 'refused', db: 'app', dictionary: 'full', named, place, ...(ts === false ? { ts } : {}) });
    }
  }, 90_000);

  const ofKind = (kind: string): Row[] => rows.filter((row) => row['kind'] === kind);

  it('can be made', () => {
    expect(broken).toEqual([]);
  });

  it('have names of their own', () => {
    const names = rows.map((row) => String(row['name']));
    expect(names.filter((name, index) => names.indexOf(name) !== index)).toEqual([]);
  });

  it('are those of the file', () => {
    const made = `${JSON.stringify({ version: 1, dictionaries: dictionariesJson(), vectors: rows }, null, 2)}\n`;
    const file = readFileSync(CORPUS, 'utf8');
    const output = process.env['NAMED_VECTORS_OUT'];
    if (made !== file && output !== undefined) writeFileSync(output, made);
    const known = new Map((JSON.parse(file) as { vectors: Row[] }).vectors.map((row) => [row['name'], JSON.stringify(row)]));
    const changed = rows.filter((row) => known.get(row['name']) !== JSON.stringify(row)).map((row) => row['name']);
    expect({ rows: changed.length, first: changed.slice(0, 20) }).toEqual({ rows: 0, first: [] });
    // Rows that are gone, their order and the dictionaries.
    expect(made === file).toBe(true);
  });

  it('hold every variant of a request', () => {
    expect(requestCoverage(ofKind('request'))).toEqual([]);
  });

  it('hold every reply', () => {
    expect(replyCoverage(ofKind('reply'))).toEqual([]);
  });

  it('list a name as written where the client does not send without it', () => {
    const namesOf = (name: string): unknown => rows.find((row) => row['name'] === name)?.['names'];
    expect(namesOf('insert')).toEqual({ main: { read: [], write: ['age', 'name'] } });
    expect(namesOf('read eq')).toEqual({ main: { read: ['age'], write: [] } });
    expect(namesOf('subscribe beside a read')).toEqual({ main: { read: ['email'], write: ['age'] } });
    expect(namesOf('batch with branches')).toEqual({ main: { read: ['age'], write: ['body'] } });
    expect(namesOf('read history')).toEqual({ main: { read: ['_ts', '_version'], write: [] } });
    expect(namesOf('get_record')).toEqual({ second: { read: [], write: [] } });
    expect(namesOf('ping')).toEqual({});
  });
});

describe('the named form of a request', () => {
  it.each(cases.map((testCase) => [testCase.name, testCase] as const))('%s: reads back to the same bytes', async (_, testCase) => {
    const request = await testCase.request();
    const again = reread(request, 'form') as object;
    expect(visible(again)).toEqual(visible(request));
    expect(hexOf(await requestBytes(again, testCase.dictionary)))
      .toBe(hexOf(await requestBytes(request, testCase.dictionary)));
  });
});

describe('the named form of a reply', () => {
  it.each(replies.map((reply) => [reply.name, reply] as const))('%s: reads back to the same value', async (_, reply) => {
    const answer = await answerTo(await requestNamed(reply.answers), reply.reply);
    expect(visible(reread(answer, 'reply'))).toEqual(visible(answer));
  });
});

/** What a caller gets of the row: its value, or the members of the error. */
function givenBy(named: unknown, request: object): unknown {
  try {
    return fromNamedReply(named, toNamedRequest(request as RootRequest));
  } catch (error) {
    if (!(error instanceof ShamirDbError)) throw error;
    return refusalOf((named as { kind: string }).kind, error);
  }
}

describe('fromNamedReply', () => {
  it.each(replies.map((reply) => [reply.name, reply] as const))('%s: gives what the client gives', async (_, reply) => {
    const request = await requestNamed(reply.answers);
    const answer = await answerTo(request, reply.reply);
    const named: unknown = JSON.parse(JSON.stringify(tag(answer, 'reply')));
    // A `bigint` is not equal to a `number`.
    expect(givenBy(asWritten(named), request)).toEqual(expectedFrom(answer));
  });
});

describe('a refused request', () => {
  it.each(refused.map((testCase) => [testCase.name, testCase] as const))('%s', async (_, { named, ts }) => {
    const error = await refusal(named);
    if (ts === false) expect(error).toBeUndefined();
    else expectRefusedForm(error);
  });
});

describe('what TypeScript cannot send', () => {
  it.each(UNSENDABLE.map((entry) => [entry.what, entry] as const))('%s', async (_, { attempt, becomes }) => {
    if (becomes === undefined) {
      expectRefusedForm(await sendRegistering(attempt()).then(() => undefined, (error: unknown) => error));
    } else {
      expect(hexOf(await requestBytes(attempt()))).toBe(hexOf(await requestBytes(becomes())));
      expect(toNamedRequest(attempt() as RootRequest)).toEqual(toNamedRequest(becomes() as RootRequest));
    }
  });
});

describe('tags', () => {
  const marked = { $fn: 'NOW' };

  it.each<[place: Place, json: unknown, value: unknown]>([
    ['written', null, null],
    ['written', Number.MAX_SAFE_INTEGER, BigInt(Number.MAX_SAFE_INTEGER)],
    ['written', { $i64: '9007199254740992' }, 1n << 53n],
    ['written', { $i64: '-9223372036854775808' }, -(1n << 63n)],
    ['form', { $u64: '9223372036854775808' }, 1n << 63n],
    ['filter', { op: 'eq', field: ['n'], value: { $big: '18446744073709551616' } }, filter.eq('n', 1n << 64n)],
    [
      'filter',
      { op: 'in', field: ['n'], values: [{ $big: '-9223372036854775809' }] },
      filter.in_('n', [-(1n << 63n) - 1n]),
    ],
    ['data', 1.25, 1.25],
    ['written', { $f64: '-0' }, float(-0)],
    ['inserted', { $f64: '5' }, float(5)],
    ['expression', { $f64: '1e+300' }, float(1e300)],
    ['constant', { $f64: '2' }, float(2)],
    ['data', 0.5, float(0.5)],
    ['float', { $f64: '-0' }, -0],
    ['float', { $f64: '1e+300' }, 1e300],
    ['float', 5, 5],
    ['reply', { $f64: 'NaN' }, NaN],
    ['reply', { $f64: '-Infinity' }, -Infinity],
    ['reply', { $f64: '-0' }, -0],
    ['reply', { $f64: '1e+300' }, 1e300],
    ['form', { $bin: '' }, new Uint8Array()],
    ['data', { $bin: '-_8' }, new Uint8Array([251, 255])],
    ['reply', { $set: [1, 'a'] }, new Set([1, 'a'])],
    ['written', { $fn: 'NOW' }, expression({ ...marked })],
    ['expression', { $fn: 'NOW' }, expression({ ...marked })],
    ['written', { $map: { $fn: 'NOW' } }, marked],
    ['reply', { $map: { $fn: 'NOW' } }, marked],
    ['data', { $map: { $map: { $map: { $i64: 1 } } } }, { $map: { $i64: 1 } }],
    ['reply', { $map: { $query: 'adults', path: '[0].name' } }, { $query: 'adults', path: '[0].name' }],
    ['written', { $map: { $weight: 1 } }, { $weight: 1 }],
    ['written', { $i64: 1, id: 2 }, { $i64: 1, id: 2 }],
    ['reply', { $ref: 1, id: 2 }, { $ref: 1, id: 2 }],
    ['bindings', { $fn: 5 }, { $fn: 5 }],
  ])('%s %j', (place, json, value) => {
    expect(tag(value, place)).toEqual(json);
    expect(visible(untag(json, place))).toEqual(visible(value));
  });

  it('of a float that is not finite or has lost digits are refused', () => {
    for (const value of [NaN, Infinity, 1e300]) expect(() => tag(value, 'written')).toThrow(NamedFormError);
  });

  it('tell a member that is not sent from a stored null', () => {
    expect(tag({ alias: undefined, path: ['age'] }, 'form')).toEqual({ path: ['age'] });
    expect(tag({ age: undefined, tags: [undefined] }, 'written')).toEqual({ age: null, tags: [null] });
  });
});
