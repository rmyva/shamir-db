/** A fake-peer session whose requests and replies are read and written as numeric frames. */

import {
  openFakeSessionClient,
  waitFor,
  type FakeClientOptions,
  type FakeClientSession,
} from '../../../../__tests__/connection/session-wire/session-peer.js';
import { decodeDbRequest } from '../../../support/wire-dict/root/request.js';
import { encodeDbResponse } from '../../../support/wire-dict/root/response.js';
import { numericResponseEnvelope } from '../../../support/wire-dict/__tests__/numeric-envelope.js';

type Rec = Record<string, any>;

/** Incarnation of the delivered dictionary of `app.main`. */
export const INC = new Uint8Array(16).fill(0x11);

export async function openSession(opts: FakeClientOptions = {}): Promise<FakeClientSession> {
  return openFakeSessionClient({
    requestTimeoutMs: 0,
    dictionaries: [{
      database: 'app',
      repo: 'main',
      incarnation: INC,
      watermark: 2n,
      complete: true,
      entries: [[1n, 'name'], [2n, 'qty']],
    }],
    ...opts,
  });
}

/** The decoded `DbRequest` of the `n`-th request frame (from 1), once it left. */
export async function request(session: FakeClientSession, n = 1): Promise<Rec> {
  await waitFor(() => session.requestFrames().length >= n, 30_000, `request ${n}`);
  return decodeDbRequest(session.requestFrames()[n - 1]!.envelope.body) as unknown as Rec;
}

export function reply(session: FakeClientSession, response: Rec, n = 1): void {
  const rid = session.requestFrames()[n - 1]!.envelope.requestId;
  session.socket.pushFrame(numericResponseEnvelope(rid, encodeDbResponse(response as never)));
}

/** A batch reply of one op that answers with `record`. */
export function batchReply(record: Rec): Rec {
  return {
    kind: 'batch',
    response: { id: 1, results: { 0: { records: [record] } }, execution_plan: [], execution_time_us: 0 },
  };
}

/** The sole op of an `execute` request. */
export function soleOp(req: Rec): Rec {
  return req['batch'].queries['0'].op;
}
