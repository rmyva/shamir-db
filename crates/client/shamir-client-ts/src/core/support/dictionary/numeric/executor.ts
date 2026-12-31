/**
 * The numeric wire without a session: lower by the cached dictionaries,
 * encode, decode, name the reply. `ShamirClient` uses the same lowering,
 * decoding and `NumericSession` over its own envelope; the Node package
 * calls `createNumericExecutor` over its transport.
 *
 * PLATFORM-AGNOSTIC.
 */

import { abortable, type Call } from '../../../client/api/abort.js';
import { getDdlOpStatus } from '../../../client/api/internals.js';
import { isRepeatable, refusedRequest } from '../../../client/api/repeatable.js';
import type { TxOpened } from '../../../client/api/internals.js';
import { CURRENT_QUERY_LANG_VERSION } from '../../../protocol/scram.js';
import { commitTransaction } from '../../../visibility/commit.js';
import { keepBigInt, position, validateTransactionVisibility } from '../../../visibility/positions.js';
import { responseError } from '../../../visibility/errors.js';
import type { VisibilityState, VisibilityWait } from '../../../visibility/types.js';
import { waitForVisibility } from '../../../visibility/wait.js';
import { ShamirAbortError, ShamirDbError } from '../../errors.js';
import {
  BridgeUnsupportedError,
  decodeDbReply,
  deriveGrantExpectations,
} from '../../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { sliceCodec } from '../../wire-dict/adapters/slice-codec.js';
import { WireStrictError } from '../../wire-dict/primitives/errors.js';
import { REQUEST_DEPTH_BUDGET } from '../../wire-dict/primitives/slice-depth.js';
import { WireWriter } from '../../wire-dict/primitives/writer.js';
import { encodeDbRequest } from '../../wire-dict/root/request.js';
import { DictionaryCache } from '../dictionary-cache.js';
import { lowerForWire, wireDictionaryTransport } from '../dictionary-execute.js';
import type { BatchResponse, DdlOpStatus, IsolationLevel, TransactionInfo } from '../../../types/write/batch.js';
import { NumericSession, type AbsentNames } from './session.js';

type Rec = Record<string, unknown>;

/** The calls the executor needs from its host. */
export interface NumericTransport {
  /** `batchBytes` is a numeric `BatchRequest`; resolves a numeric `DbResponse`. */
  execute(db: string, batchBytes: Uint8Array): Promise<Uint8Array>;
  /** A numeric `DbRequest`, answered by a numeric `DbResponse`; needed by every method but `execute`. */
  request?(requestBytes: Uint8Array): Promise<Uint8Array>;
}

export interface NumericExecutor {
  /** A public (named) batch in, a public batch response out. */
  execute(db: string, batch: object): Promise<BatchResponse>;
  /** Any public `DbRequest`, answered by its named `DbResponse`; a refusal is thrown. */
  request(req: object): Promise<Rec>;
  txBegin(db: string, repo: string, isolation?: IsolationLevel): Promise<TxOpened>;
  txExecute(db: string, txHandle: number | bigint, batch: object): Promise<BatchResponse>;
  txCommit(db: string, txHandle: number | bigint, visibilityWait?: VisibilityWait): Promise<TransactionInfo>;
  txRollback(db: string, txHandle: number | bigint): Promise<void>;
  waitForVisibility(db: string, repo: string, version: bigint, wait: VisibilityWait): Promise<VisibilityState>;
  /** One record by its 16-byte id, without a cursor. */
  getRecord(db: string, repo: string, table: string, key: Uint8Array): Promise<unknown>;
  /** The operator status of the server (superuser). */
  status(): Promise<unknown>;
  ddlOpStatus(db: string, repo: string, table: string, opId: string): Promise<DdlOpStatus | null>;
  /** Names the payloads of the pushes of the subscribe op `op` of a batch on `db`. */
  subscription(db: string, op: object): (data: Uint8Array) => Promise<Rec>;
  /**
   * The same executor, its calls ended by `signal` as those of `ShamirClient`:
   * they reject at once, a request not yet sent is never sent.
   */
  withSignal(signal: AbortSignal | undefined): NumericExecutor;
}

export { lowerForWire };

/** A request that cannot be written is refused before anything is sent. */
function refusable(write: () => Uint8Array): Uint8Array {
  try {
    return write();
  } catch (error) {
    if (error instanceof WireStrictError || error instanceof BridgeUnsupportedError) {
      throw new ShamirDbError('validation', error.message);
    }
    throw error;
  }
}

/** The bytes of one batch; `ready` is the request already lowered. */
function batchBytes(cache: DictionaryCache, req: object, absent: AbsentNames, ready?: { op: string }): Uint8Array {
  return refusable(() => {
    const lowered = (ready ?? lowerForWire(cache, req, absent)) as { op: string; batch?: unknown };
    const writer = new WireWriter();
    sliceCodec().write(writer, 'BatchRequest', lowered.batch, REQUEST_DEPTH_BUDGET);
    return writer.finish();
  });
}

/** A lost reply of a request that may be repeated leaves nothing unknown. */
async function settled(req: object, reply: Promise<Uint8Array>): Promise<Uint8Array> {
  try {
    return await reply;
  } catch (error) {
    const lost = error as { unknownOutcome?: unknown } | null | undefined;
    if (lost?.unknownOutcome === true && isRepeatable(req as Rec)) lost.unknownOutcome = false;
    throw error;
  }
}

function expect(reply: Rec, kind: string): Rec {
  if (reply['kind'] !== kind) throw new Error(`unexpected DbResponse kind: ${String(reply['kind'])}, not ${kind}`);
  return reply;
}

/**
 * Dictionaries are learned on demand through `transport`; pass `dictionaries`
 * to seed them with what the authorization delivered.
 */
export function createNumericExecutor(
  transport: NumericTransport,
  dictionaries: DictionaryCache = new DictionaryCache(),
): NumericExecutor {
  /** Refuses a request whose signal fired while it waited; marks it sent. */
  const dispatch = (req: object, call: Call): void => {
    if (call.signal?.aborted) {
      throw new ShamirAbortError(call.signal.reason, call.sent && !isRepeatable(req as Rec));
    }
    call.sent = true;
  };
  const roundtrip = async (
    req: object,
    absent: AbsentNames,
    call: Call,
    ready?: { op: string },
  ): Promise<Rec> => {
    const { db, batch } = req as { db: string; batch: object };
    const bytes = batchBytes(dictionaries, req, absent, ready);
    dispatch(req, call);
    const sent = settled(req, transport.execute(db, bytes));
    const reply = decodeDbReply(await sent, deriveGrantExpectations(batch));
    if (reply['kind'] !== 'batch') throw refusedRequest(responseError(reply), req, reply);
    return reply;
  };
  const whole = async (
    req: object,
    absent: AbsentNames,
    call: Call,
    ready?: { op: string },
  ): Promise<Rec> => {
    if (transport.request === undefined) throw new Error('this transport carries batches only');
    const bytes = refusable(() =>
      encodeDbRequest((ready ?? lowerForWire(dictionaries, req, absent)) as never));
    const batch = (req as { batch?: object }).batch ?? {};
    dispatch(req, call);
    const sent = settled(req, transport.request(bytes));
    const reply = decodeDbReply(await sent, deriveGrantExpectations(batch));
    if (reply['kind'] === 'error' || reply['kind'] === 'as_of_visibility_timeout') {
      throw refusedRequest(responseError(reply), req, reply);
    }
    return reply;
  };

  const bound = (signal?: AbortSignal): NumericExecutor => {
    const run = (req: object, via: typeof roundtrip): Promise<Rec> => {
      if (signal?.aborted) return Promise.reject(new ShamirAbortError(signal.reason, false));
      const call: Call = { signal, sent: false };
      const reply = session.send(req, (r, absent, ready) => via(r, absent, call, ready));
      return abortable(call, isRepeatable(req as Rec), reply);
    };
    const request = (req: object): Promise<Rec> => run(req, whole);
    const execute = async (db: string, batch: object): Promise<BatchResponse> => {
      const req = { op: 'execute', query_version: CURRENT_QUERY_LANG_VERSION, db, batch };
      const response = (await run(req, roundtrip))['response'] as BatchResponse;
      if (response.transaction != null) validateTransactionVisibility(response.transaction);
      return response;
    };
    return {
      execute,
      request,
      async txBegin(db, repo, isolation) {
        const reply = expect(await request({
          op: 'tx_begin',
          query_version: CURRENT_QUERY_LANG_VERSION,
          db,
          repo,
          ...(isolation === undefined ? {} : { isolation }),
        }), 'tx_opened');
        const optionalPosition = (key: 'idle_timeout_secs' | 'lifetime_secs'): Partial<TxOpened> => {
          const value = reply[key];
          return value == null ? {} : { [key]: position(value) };
        };
        const opened: TxOpened = {
          tx_handle: reply['tx_handle'] as number,
          snapshot_version: reply['snapshot_version'] as bigint,
          isolation: reply['isolation'] as string,
          ...optionalPosition('idle_timeout_secs'),
          ...optionalPosition('lifetime_secs'),
        };
        if (reply['idle_timeout_secs'] == null) delete opened.idle_timeout_secs;
        if (reply['lifetime_secs'] == null) delete opened.lifetime_secs;
        return keepBigInt(opened, ['snapshot_version', 'idle_timeout_secs', 'lifetime_secs']);
      },
      async txExecute(db, txHandle, batch) {
        const req = { op: 'tx_execute', query_version: CURRENT_QUERY_LANG_VERSION, db, tx_handle: txHandle, batch };
        return expect(await request(req), 'tx_batch')['response'] as BatchResponse;
      },
      txCommit: (db, txHandle, visibilityWait) => commitTransaction(request, db, txHandle as number, visibilityWait),
      async txRollback(db, txHandle) {
        expect(await request({ op: 'tx_rollback', db, tx_handle: txHandle }), 'tx_rolled_back');
      },
      waitForVisibility: (db, repo, version, wait) => waitForVisibility(request, db, repo, version, wait),
      async getRecord(db, repo, table, key) {
        return expect(await request({ op: 'get_record', db, repo, table, key }), 'record')['record'];
      },
      async status() {
        return expect(await request({ op: 'status' }), 'status')['status'];
      },
      ddlOpStatus: (db, repo, table, opId) => getDdlOpStatus(db, repo, table, opId, request),
      subscription: (db, op) => session.pushNamer(db, op),
      withSignal: bound,
    };
  };
  // The dictionary control batches carry no signal: other calls wait for them.
  const session: NumericSession = new NumericSession(
    dictionaries,
    wireDictionaryTransport((db, batch) => plain.execute(db, batch)),
  );
  const plain = bound();
  return plain;
}
