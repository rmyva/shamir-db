/**
 * Cursor request-builder wire-shape tests (FG-5a).
 */

import { readFileSync } from 'node:fs';

import { describe, it, expect } from 'vitest';
import { createCursor, fetchNext, cancelCursor } from '../cursor.js';
import { Batch } from '../../write/batch.js';
import { Query } from '../query.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../../protocol/scram.js';

const SERVER_TEXT = new URL(
  '../../../../../../../query/shamir-query-types/src/read/clause/limit.rs',
  import.meta.url,
);

describe('createCursor', () => {
  // Red before (#2839): the server dropped the page and gave all rows.
  it('refuses a query with a page of its own, in the words of the server', () => {
    const text = /REFUSED_ON_A_CURSOR: &str =\s*"([^"]+)"/.exec(readFileSync(SERVER_TEXT, 'utf8'))?.[1];
    expect(text).toMatch(/^a cursor gives all rows/);
    const byAge = () => Query.from('users').orderByAsc('age');
    for (const query of [
      byAge().limit(10),
      byAge().offset(0),
      byAge().page(1, 10),
      byAge().after([1]),
      byAge().limit(10).build(),
    ]) {
      expect(() => createCursor('app', query, 50)).toThrow(new Error(text));
      expect(() => Batch.createCursor('app', query, 50)).toThrow(new Error(text));
    }
  });

  it('builds the expected DbRequest::CreateCursor wire shape from a Query builder', () => {
    const req = createCursor('app', Query.from('users'), 50);
    expect(req).toEqual({
      op: 'create_cursor',
      query_version: CURRENT_QUERY_LANG_VERSION,
      db: 'app',
      query: { from: 'users' },
      page_size: 50,
    });
  });

  it('accepts a raw ReadQuery object unchanged', () => {
    const req = createCursor('app', { from: 'users' }, 25);
    expect(req).toEqual({
      op: 'create_cursor',
      query_version: CURRENT_QUERY_LANG_VERSION,
      db: 'app',
      query: { from: 'users' },
      page_size: 25,
    });
  });
});

describe('fetchNext', () => {
  it('builds the expected DbRequest::FetchNext wire shape', () => {
    const req = fetchNext(7, 25);
    expect(req).toEqual({
      op: 'fetch_next',
      cursor_id: 7,
      page_size: 25,
    });
  });

  it('omits page_size from the wire shape when pageSize is not provided (CR-B3, #769)', () => {
    const req = fetchNext(7);
    expect(req).toEqual({
      op: 'fetch_next',
      cursor_id: 7,
    });
    expect('page_size' in req).toBe(false);
  });

  it('omits page_size from the wire shape when pageSize is explicitly undefined', () => {
    const req = fetchNext(7, undefined);
    expect(req).toEqual({
      op: 'fetch_next',
      cursor_id: 7,
    });
    expect('page_size' in req).toBe(false);
  });
});

describe('cancelCursor', () => {
  it('builds the expected DbRequest::CancelCursor wire shape', () => {
    const req = cancelCursor(9);
    expect(req).toEqual({
      op: 'cancel_cursor',
      cursor_id: 9,
    });
  });
});

describe('Batch static cursor helpers', () => {
  it('Batch.createCursor forwards to the createCursor builder', () => {
    const req = Batch.createCursor('app', Query.from('users'), 50);
    expect(req).toEqual({
      op: 'create_cursor',
      query_version: CURRENT_QUERY_LANG_VERSION,
      db: 'app',
      query: { from: 'users' },
      page_size: 50,
    });
  });

  it('Batch.fetchNext forwards to the fetchNext builder', () => {
    const req = Batch.fetchNext(7, 25);
    expect(req).toEqual({
      op: 'fetch_next',
      cursor_id: 7,
      page_size: 25,
    });
  });

  it('Batch.fetchNext omits page_size when pageSize is not provided (CR-B3, #769)', () => {
    const req = Batch.fetchNext(7);
    expect(req).toEqual({
      op: 'fetch_next',
      cursor_id: 7,
    });
    expect('page_size' in req).toBe(false);
  });

  it('Batch.cancelCursor forwards to the cancelCursor builder', () => {
    const req = Batch.cancelCursor(9);
    expect(req).toEqual({
      op: 'cancel_cursor',
      cursor_id: 9,
    });
  });
});
