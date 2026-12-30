/** Complete named-vector corpus: named requests, replies, and intentional refusals. */

import { readFileSync, writeFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { admin } from './cases/admin.js';
import { ddl } from './cases/ddl.js';
import { reads, planReplies as readPlanReplies } from './cases/reads.js';
import { refused, refusalDetails } from './cases/refused.js';
import { roots } from './cases/roots.js';
import { values } from './cases/values.js';
import { writes, planReplies as writePlanReplies } from './cases/writes.js';
import { buildRow, dictionaries, initDictionary } from './build-row.js';
import { checkCoverage } from './coverage.js';
import { replyRows } from './replies.js';
import { tag, tagExamples, untag } from './tags.js';
import { insert } from '../../../../../builders/write/write.js';
import { encode, cacheWith, execute } from '../fixtures.js';
import { expression } from '../../../../../builders/read/expression.js';

const specUrl = new URL('../../../../../../../../../../docs/guide-docs/client-server-protocol-spec/named_vectors.json', import.meta.url);

const validCases = [...ddl, ...admin, ...reads, ...writes, ...values, ...roots];
const replyPlans = { ...readPlanReplies, ...writePlanReplies };

async function requestRows(): Promise<Record<string, unknown>[]> {
  initDictionary(validCases);
  const rows: Record<string, unknown>[] = [];
  for (const testCase of validCases) {
    const built = await buildRow(testCase, replyPlans[testCase.name]);
    rows.push(...built.map((row) => row['kind'] === 'request'
      ? { ...row, covers: testCase.covers }
      : row));
  }
  return rows;
}

function typeShape(value: unknown): unknown {
  if (value === null) return 'null';
  if (value instanceof Uint8Array) return ['Uint8Array', value.length];
  if (value instanceof Set) return ['Set', [...value].filter((child) => child !== undefined && typeof child !== 'function').map(typeShape)];
  if (Array.isArray(value)) return ['Array', value.filter((child) => child !== undefined && typeof child !== 'function').map(typeShape)];
  if (typeof value === 'object') {
    const symbols = Object.getOwnPropertySymbols(value).map((symbol) => Symbol.keyFor(symbol) ?? symbol.description ?? 'symbol').sort();
    return ['Object', Object.getPrototypeOf(value) === null ? 'null-prototype' : 'plain', symbols,
      Object.entries(value).filter(([, child]) => child !== undefined && typeof child !== 'function').map(([key, child]) => [key, typeShape(child)])];
  }
  if (typeof value === 'number') {
    if (Number.isNaN(value)) return 'number:NaN';
    if (Object.is(value, -0)) return 'number:-0';
    return `number:${String(value)}`;
  }
  return typeof value;
}

function sanitized(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(sanitized);
  if (value !== null && typeof value === 'object' && !(value instanceof Uint8Array) && !(value instanceof Set)) {
    const out: Record<string, unknown> = {};
    for (const [key, child] of Object.entries(value)) {
      if (child !== undefined && typeof child !== 'function') out[key] = sanitized(child);
    }
    return out;
  }
  if (value instanceof Set) return [...value].map(sanitized);
  return value;
}

function refusalRows(): Record<string, unknown>[] {
  return refused.map((testCase) => ({
    name: testCase.name,
    kind: 'refused',
    db: 'app',
    dictionary: 'full',
    named: testCase.request(),
    ...refusalDetails[testCase.name],
  }));
}

describe('named numeric vector corpus', () => {
  it('matches the protocol-spec corpus', async () => {
    const requests = await requestRows();
    const vectors = [...requests, ...await replyRows(), ...refusalRows()];
    const actual = { version: 1, dictionaries, vectors };
    const expected = JSON.parse(readFileSync(specUrl, 'utf8')) as unknown;

    if (JSON.stringify(actual, null, 2) !== JSON.stringify(expected, null, 2)) {
      const output = process.env['NAMED_VECTORS_OUT'];
      if (output !== undefined) writeFileSync(output, `${JSON.stringify(actual, null, 2)}\n`);
    }
    expect(JSON.stringify(actual, null, 2)).toBe(JSON.stringify(expected, null, 2));
  });

  it('covers every declared named request independently of the spec snapshot', async () => {
    checkCoverage([...await requestRows(), ...await replyRows()]);
  });

  it.each(validCases)('round-trips request:$name through JSON tags without changing its type or value', (testCase) => {
    const value = testCase.request();
    const serialized = JSON.parse(JSON.stringify(tag(value))!) as unknown;
    const restored = untag(serialized);
    expect(typeShape(restored)).toEqual(typeShape(value));
    expect(sanitized(restored)).toEqual(sanitized(value));
  });

  it.each(tagExamples.map((value, index) => ({ name: `tag-example:${index}`, value })))('round-trips $name through JSON tags', ({ value }) => {
    const serialized = JSON.parse(JSON.stringify(tag(value))!) as unknown;
    expect(typeShape(untag(serialized))).toEqual(typeShape(value));
    expect(sanitized(untag(serialized))).toEqual(sanitized(value));
  });

  it('validates tagged scalar types and preserves expression marking', () => {
    expect(() => untag({ $i64: 5 })).toThrow(TypeError);
    expect(untag({ $f64: '5' })).toBe(5);
    const raw = untag({ $map: { $fn: 'NOW' } });
    const marked = untag({ $fn: 'NOW' });
    const queryMarked = untag({ $query: 'source', path: '[0].age' });
    expect(Object.getOwnPropertySymbols(raw as object)).not.toContain(Symbol.for('@shamir/client.expression'));
    expect(Object.getOwnPropertySymbols(marked as object)).toContain(Symbol.for('@shamir/client.expression'));
    expect(Object.getOwnPropertySymbols(queryMarked as object)).toContain(Symbol.for('@shamir/client.expression'));
    expect(marked).toEqual(expression({ $fn: 'NOW' }));
    expect(queryMarked).toEqual(expression({ $query: 'source', path: '[0].age' }));
  });

  it('rejects non-finite data values when encoding a request', () => {
    const cache = cacheWith(['people', 'age']);
    for (const value of [NaN, Infinity, -Infinity]) {
      const request = execute({ add: insert('people', { age: value }) });
      expect(() => encode(request, cache)).toThrow();
    }
  });

  it('keeps refusal regressions raw-only and tied to their named cases', () => {
    const rows = refusalRows();
    expect(rows).toHaveLength(refused.length);

    for (const [index, testCase] of refused.entries()) {
      const row = rows[index]!;
      expect(row).toEqual({
        name: testCase.name,
        kind: 'refused',
        db: 'app',
        dictionary: 'full',
        named: testCase.request(),
        ...refusalDetails[testCase.name],
      });
      expect(row).not.toHaveProperty('hex');
      expect(row).not.toHaveProperty('bytes');
      expect(row).not.toHaveProperty('wire');
    }
  });
});
