import { ShamirClient } from '../../client/client.js';
import { encode } from '../../protocol/framing.js';
import { decodeDbRequest } from '../../support/wire-dict/root/request.js';
import { encodeDbResponse } from '../../support/wire-dict/root/response.js';
import { decodeProofRequestFrame } from '../../../session-wire/proof.js';
import { openFakeSessionClient } from '../../../__tests__/connection/session-wire/session-peer.js';
import { numericResponseEnvelope } from '../../support/wire-dict/__tests__/numeric-envelope.js';

function toAdapterValue(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(toAdapterValue);
  if (value === null || typeof value !== 'object' || value instanceof Uint8Array) return value;
  const entries = Object.entries(value as Record<string, unknown>).map(([key, item]) => ({ key, value: toAdapterValue(item) }));
  return { entries };
}

function toAdapterResponse(response: Record<string, unknown>): { kind: string } & Record<string, unknown> {
  if (response.kind !== 'batch' && response.kind !== 'tx_batch') return response as { kind: string } & Record<string, unknown>;
  const batch = response.response as Record<string, unknown>;
  const results = batch['results'] as Record<string, Record<string, unknown>>;
  const adaptedResults: Record<string, unknown> = {};
  for (const [alias, result] of Object.entries(results)) {
    adaptedResults[alias] = {
      ...(Array.isArray(result['records']) ? { records: result['records'].map(toAdapterValue) } : {}),
      ...('value' in result ? { value: toAdapterValue(result['value']) } : {}),
      ...Object.fromEntries(Object.entries(result).filter(([key]) => key !== 'records' && key !== 'value')),
    };
  }
  return {
    ...response,
    response: { ...batch, id: toAdapterValue(batch['id']), results: adaptedResults },
  } as unknown as { kind: string } & Record<string, unknown>;
}


export async function fixture(requestTimeoutMs = 0, transport: 'browser' | 'ipc' = 'browser'): Promise<{
  client: ShamirClient;
  requests: Record<string, unknown>[];
  nextRequest: () => Promise<Record<string, unknown>>;
  respond: (response: Record<string, unknown>) => void;
  respondNumeric: (response: unknown) => void;
}> {
  let rid = 0;
  const queue: Record<string, unknown>[] = [];
  const waiters: Array<(request: Record<string, unknown>) => void> = [];
  const requests: Record<string, unknown>[] = [];
  const session = await openFakeSessionClient({
    requestTimeoutMs,
    transport: transport === 'ipc' ? 'ipc' : 'ws-browser',
  });
  // Intercept every request proof frame the client sends AFTER the two
  // reconnect handshake frames: decode the inner DbRequest, remember its rid,
  // and release the queued `nextRequest` waiter.
  session.socket.onSend = (body) => {
    let frame: ReturnType<typeof decodeProofRequestFrame>;
    try {
      frame = decodeProofRequestFrame(body);
    } catch {
      // Handshake / non-proof frames are not session request envelopes.
      return;
    }
    rid = frame.envelope.requestId ?? 0;
    const request = decodeDbRequest(frame.envelope.body) as Record<string, unknown>;
    requests.push(request);
    const waiter = waiters.shift();
    if (waiter !== undefined) waiter(request); else queue.push(request);
  };
  const client: ShamirClient = session.client;
  return { client, requests, nextRequest: () => {
    const request = queue.shift();
    return request !== undefined ? Promise.resolve(request)
      : new Promise((resolve) => { waiters.push(resolve); });
  }, respond: (response) => {
    session.socket.pushFrame(numericResponseEnvelope(rid, encodeDbResponse(toAdapterResponse(response))));
  }, respondNumeric: (response) => {
    // A Uint8Array is an intentionally pre-encoded (possibly malformed)
    // numeric DbResponse body; it bypasses encodeDbResponse, which refuses
    // malformed payload values by design.
    const body = response === null
      ? encode(null)
      : response instanceof Uint8Array
        ? response
        : encodeDbResponse(toAdapterResponse(response as Record<string, unknown>));
    session.socket.pushFrame(numericResponseEnvelope(rid, body));
  } };
}
