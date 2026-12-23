/**
 * RecordId wire tests against the numeric OQL/DDL root codec.
 * RecordId is a canonical base58 string in the numeric wire schema; ordinary
 * DB payloads are numeric positional values (not named MessagePack maps).
 */

import { describe, it, expect } from 'vitest';
import { decodeProofRequestFrame } from '../../../session-wire/proof.js';
import { numericResponseEnvelope } from '../../support/wire-dict/__tests__/numeric-envelope.js';
import { openFakeSessionClient, waitFor, type FakeClientSession } from '../../../__tests__/connection/session-wire/session-peer.js';
import { encodeDbRequest, decodeDbRequest } from '../../support/wire-dict/root/request.js';
import { encodeDbResponse, decodeDbResponse } from '../../support/wire-dict/root/response.js';

const OP_ID = '8DfbjXLth7APvt3qQPgtf';
const BASE58_RE = /^[1-9A-HJ-NP-Za-km-z]{16,22}$/;

/** Assert that the canonical id occurs as MessagePack str, never bin. */
function assertIdIsMsgpackString(bytes: Uint8Array, id: string): void {
  const text = new TextEncoder().encode(id);
  for (let i = 1; i + text.length <= bytes.length; i++) {
    let match = true;
    for (let j = 0; j < text.length; j++) {
      if (bytes[i + j] !== text[j]) { match = false; break; }
    }
    if (match) {
      expect(bytes[i - 1]).toBe(0xa0 + text.length);
      return;
    }
  }
  throw new Error(`RecordId string not found in numeric bytes`);
}

async function makeClient(): Promise<FakeClientSession> {
  return openFakeSessionClient({ requestTimeoutMs: 0 });
}

describe('RecordId in numeric DB payloads', () => {
  it('round-trips QueryResult.op_id through the cursor-page response codec', () => {
    const bytes = encodeDbResponse({
      kind: 'cursor_page',
      cursor_id: 1,
      page: { records: [], op_id: OP_ID },
      has_more: false,
    });
    assertIdIsMsgpackString(bytes, OP_ID);
    const response = decodeDbResponse(bytes);
    const page = response.page as { records: unknown[]; op_id: unknown };
    expect(page.records).toEqual([]);
    expect(typeof page.op_id).toBe('string');
    expect(page.op_id).toMatch(BASE58_RE);
    expect(page.op_id).toBe(OP_ID);
  });

  it('round-trips DdlOpStatus.op_id through its numeric DbResponse variant', () => {
    const statusBytes = encodeDbResponse({
      kind: 'ddl_op_status',
      // `DdlOpKind::Other` is a UNIT variant (read/clause/ddl.rs 89-91;
      // oracle ddl_op_kind_tests.rs 196: the bare id 0x0a) — the named
      // form of a unit variant is the bare wire string, never a
      // discriminated object.
      status: { op_id: OP_ID, kind: 'other', state: 'in_progress' },
    });
    assertIdIsMsgpackString(statusBytes, OP_ID);
    const status = decodeDbResponse(statusBytes);
    const statusId = (status.status as { op_id: unknown }).op_id;
    expect(typeof statusId).toBe('string');
    expect(statusId).toMatch(BASE58_RE);
    expect(statusId).toBe(OP_ID);
  });

  it('round-trips DropIndexOp and RenameIndexOp through the Execute BatchOp path', () => {
    // Execute payload: {query_version, db, batch}; BatchRequest id is a
    // QueryValue (the raw Int named form is the bare number); each
    // QueryEntry carries the always-written op + return_result pair and
    // its BatchOp discriminated object { variant, ...payload fields }.
    const bytes = encodeDbRequest({
      op: 'execute',
      query_version: 4,
      db: 'db',
      batch: {
        id: 1,
        queries: {
          '0': { op: { variant: 'drop_index', drop_index: 'idx', table: 't', repo: 'main', request_id: OP_ID }, return_result: true },
          '1': { op: { variant: 'rename_index', rename_index: 'old', to: 'new', table: 't', repo: 'main', request_id: OP_ID }, return_result: true },
        },
      },
    });
    assertIdIsMsgpackString(bytes, OP_ID);
    const decoded = decodeDbRequest(bytes);
    expect(decoded.op).toBe('execute');
    expect(decoded.query_version).toBe(4);
    expect(decoded.db).toBe('db');
    const batch = decoded.batch as { id: unknown; queries: Record<string, { return_result: boolean; op: Record<string, unknown> }> };
    expect(batch.id).toBe(1);
    expect(batch.queries['0']?.return_result).toBe(true);
    expect(batch.queries['1']?.return_result).toBe(true);
    expect(batch.queries['0']?.op).toMatchObject({ variant: 'drop_index', drop_index: 'idx', table: 't', repo: 'main', request_id: OP_ID });
    expect(batch.queries['1']?.op).toMatchObject({ variant: 'rename_index', rename_index: 'old', to: 'new', table: 't', repo: 'main', request_id: OP_ID });
    for (const entry of Object.values(batch.queries)) {
      const id = entry.op.request_id;
      expect(typeof id).toBe('string');
      expect(id).toMatch(BASE58_RE);
      expect(id).toBe(OP_ID);
    }
  });
});

describe('getDdlOpStatus over a fake transport', () => {
  it('poll request carries op_id as a string in the numeric DB payload', async () => {
    const session = await makeClient();
    const pending = session.client.getDdlOpStatus('db', 'main', 't', OP_ID);
    await waitFor(() => session.requestFrames().length >= 1);
    const frame = session.requestFrames()[0]!;
    expect(typeof frame.envelope.requestId).toBe('number');
    const reqBytes = frame.envelope.body;
    assertIdIsMsgpackString(reqBytes, OP_ID);
    const req = decodeDbRequest(reqBytes);
    expect(req.op).toBe('get_ddl_op_status');
    expect(req.db).toBe('db');
    expect(req.repo).toBe('main');
    expect(req.table).toBe('t');
    expect(req.op_id).toBe(OP_ID);

    session.socket.pushFrame(numericResponseEnvelope(frame.envelope.requestId, encodeDbResponse({
      kind: 'ddl_op_status',
      // `DdlOpKind::Other` is a UNIT variant (read/clause/ddl.rs 89-91;
      // oracle ddl_op_kind_tests.rs 196: the bare id 0x0a) — the named
      // form of a unit variant is the bare wire string, never a
      // discriminated object.
      status: { op_id: OP_ID, kind: 'other', state: 'in_progress' },
    })));
    const status = await pending;
    expect(status).not.toBeNull();
    expect(status?.op_id).toBe(OP_ID);
    expect(typeof status?.op_id).toBe('string');
  });

  it('returns null when the server reports the op as unknown', async () => {
    const session = await makeClient();
    const pending = session.client.getDdlOpStatus('db', 'main', 't', OP_ID);
    await waitFor(() => session.requestFrames().length >= 1);
    const requestId = session.requestFrames()[0]!.envelope.requestId;
    session.socket.pushFrame(numericResponseEnvelope(requestId, encodeDbResponse({ kind: 'ddl_op_status', status: null })));
    expect(await pending).toBeNull();
  });
});

describe('the RecordId of a numeric row', () => {
  const row = (id: string) => ({ kind: 'record', record: { rowKind: 'result', value: 7, id } });

  it('accepts every base58 character, "i" and "o" among them', () => {
    const id = '8C2kCzsB2fJy9MiZos1mS';
    expect(decodeDbResponse(encodeDbResponse(row(id))).record).toMatchObject({ id });
  });

  it('refuses "l", which base58 does not have', () => {
    expect(() => decodeDbResponse(encodeDbResponse(row('8C2kCzsB2fJy9Ml')))).toThrow(/base58/);
  });
});
