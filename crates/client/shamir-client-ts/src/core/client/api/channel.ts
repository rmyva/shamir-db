/**
 * The request channel of one session: proof-carrying frames out, replies
 * routed back by `rid`, timeouts, aborts and the typed failures of a lost
 * reply.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { Platform } from '../../support/platform.js';
import type { WsFramer } from '../../protocol/framing.js';
import type { BatchResponse } from '../../types/write/batch.js';
import {
  ShamirAbortError,
  ShamirDbError,
  ShamirServerError,
  ShamirTimeoutError,
  ConnectionLostError,
} from '../../support/errors.js';
import { responseError, responseFaultCode } from '../../visibility/errors.js';
import { isActivityPageWire } from '../../builders/admin/activity/decode.js';
import { ActivityProtocolError } from '../../builders/admin/activity/error.js';
import { SequenceClaimer, signProofRequestFrame, encodeProofRequestFrame } from '../../../session-wire/proof.js';
import type { HolderSigner } from '../../../session-wire/credential.js';
import { decodeServerSessionFrame, type ServerSessionFrame } from '../../../session-wire/session.js';
import { DB_REQUEST_PAYLOAD_FIELDS } from '../../support/wire-dict/ids/generated/ids.gen.js';
import { encodeDbRequest } from '../../support/wire-dict/root/request.js';
import type { DictionaryCache } from '../../support/dictionary/dictionary-cache.js';
import { wireDictionaryTransport } from '../../support/dictionary/dictionary-execute.js';
import { NumericSession, type AbsentNames } from '../../support/dictionary/numeric/session.js';
import { lowerForWire } from '../../support/dictionary/numeric/executor.js';
import { deriveGrantExpectations, decodeDbReply } from '../../support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import type { GrantExpectation } from '../../support/wire-dict/adapters/impl/c4k/subscription/grant-slot.js';
import { toPushEnvelope, type SubscriptionRouter } from '../subscription-router.js';
import { abortable, type Call } from './abort.js';
import { isRepeatable, refusedRequest } from './repeatable.js';
import { requestDeadline } from './deadline.js';

/** Ops whose request grammar carries the query-version member. */
const QUERY_VERSION_OPS: ReadonlySet<string> = new Set(
  Object.entries(DB_REQUEST_PAYLOAD_FIELDS)
    .filter(([, fields]) => fields.some((field) => field.wire === 'query_version'))
    .map(([op]) => op),
);

/** Options of one call. */
export interface CallOptions {
  /**
   * Stop waiting when the signal fires: the call rejects with
   * {@link ShamirAbortError}. A request not yet sent is never sent; a sent one
   * still runs on the server.
   */
  signal?: AbortSignal;
}

/** What a session contributes to every request frame. */
export interface ChannelSession {
  handleDigest: Uint8Array;
  generation: bigint;
  generationNonce: Uint8Array;
  connectionNonce: Uint8Array;
  holder: HolderSigner;
  /** Negotiated query-language major; stamped over every outgoing
   * `query_version` the builder embedded, or filled in if omitted where declared. */
  queryVersion: number;
}

type Reply = Record<string, unknown>;

/** Monotonic milliseconds (process clock); unaffected by wall-clock changes. */
const monotonicMs = (): number => performance.now();
export type ExpectedResponse = 'activity_page';

/** Pending request slot awaiting a server response. */
interface PendingRequest {
  resolve: (v: Reply) => void;
  reject: (e: Error) => void;
  expectedResponse?: ExpectedResponse;
  expectedGrants?: ReadonlyMap<string, GrantExpectation>;
  timer?: ReturnType<typeof setTimeout>;
  request: object;
  /** A repeat after a lost reply changes nothing. */
  repeatable: boolean;
  sent: boolean;
  /** Given up (timeout, abort) while still queued: its frame is never sent. */
  dropped?: true;
}

/** A write whose frame left and whose reply will not come. */
function lostWrite(slot: PendingRequest): boolean {
  return slot.sent && !slot.repeatable;
}

/** Mark an error of an unreadable reply: a sent write may have been applied. */
function markReplyError(error: Error, slot: PendingRequest): Error {
  return slot.repeatable ? error : Object.assign(error, { unknownOutcome: true });
}

export class RequestChannel {
  private nextRequestId = 1;
  private readonly sequence = new SequenceClaimer();
  /** Serializes claim → sign → encode → send so sequences keep write order. */
  private sendChain: Promise<void> = Promise.resolve();
  /** In-flight requests keyed by `rid`, settled in the server's reply order. */
  private readonly pending = new Map<number, PendingRequest>();
  /**
   * Set once the channel is unusable; every later request rejects with it at
   * once, whatever `requestTimeoutMs` says.
   */
  private terminalError: Error | undefined;
  /** Set once the socket is closed or lost. */
  private closed = false;
  /** Set once the caller began to close: the end of the link is then no loss. */
  private closing = false;
  /** Dictionary learning and reply naming around every request. */
  private readonly numeric: NumericSession;
  /** Monotonic time the last frame actually left (the keepalive anchor). */
  private lastSendAt = monotonicMs();

  constructor(
    private readonly platform: Platform,
    private readonly framer: WsFramer,
    private readonly session: ChannelSession,
    private readonly router: SubscriptionRouter,
    private readonly dictionaries: DictionaryCache,
    /** The caller's per-request deadline in ms, `0` for none; see `requestDeadline`. */
    readonly requestTimeoutMs: number | undefined,
    execute: (db: string, batch: object) => Promise<BatchResponse>,
    private readonly onUnrouted: (frame: ServerSessionFrame) => void,
  ) {
    this.numeric = new NumericSession(dictionaries, wireDictionaryTransport(execute));
    // The sole consumer of framer.recv().
    void this.readLoop();
  }

  /** Close the socket; pending requests reject as the close arrives. */
  close(): Promise<void> {
    this.closeByCaller();
    this.closed = true;
    return this.framer.close();
  }

  /** The subscriptions end normally; call before a logout request is sent. */
  closeByCaller(): void {
    this.closing = true;
  }

  private endSubscriptions(): void {
    this.router.end(this.closing ? undefined : this.terminalError);
  }

  /** `true` once no further request can leave. */
  get isClosed(): boolean {
    return this.closed || this.terminalError !== undefined;
  }

  /** @internal See `NumericSession.pushNamer`; not part of the public API. */
  pushNamer(db: string, op: object): (data: Uint8Array) => Promise<Record<string, unknown>> {
    return this.numeric.pushNamer(db, op);
  }

  /** How many request frames were started; unchanged while the channel is quiet. */
  get requestsSent(): number {
    return this.nextRequestId;
  }

  /**
   * Milliseconds since a frame actually left the channel: the anchor moves
   * only on a successful `framer.send`, so a request that was queued, dropped
   * or failed to send never counts as activity (a request id is not traffic).
   */
  msSinceLastSend(): number {
    return monotonicMs() - this.lastSendAt;
  }

  /**
   * Make the channel unusable and close the socket. The first cause wins,
   * except over a lost connection: the client's own reason (logout, password
   * change) explains the loss it caused.
   */
  fail(error: Error): void {
    if (this.terminalError === undefined || this.terminalError instanceof ConnectionLostError) {
      this.terminalError = error;
    }
    const terminal = this.terminalError;
    this.rejectAll((slot) => (lostWrite(slot)
      ? new ConnectionLostError(terminal, true)
      : terminal));
    this.endSubscriptions();
    void this.framer.close().catch(() => undefined);
  }

  /** Round-trip one `DbRequest` and return the decoded `DbResponse`. */
  send(
    req: object,
    options?: CallOptions,
    expectedResponse?: ExpectedResponse,
    /** Internal deadline override in milliseconds; used to bound keepalive. */
    deadlineMs?: number,
  ): Promise<Reply> {
    const signal = options?.signal;
    if (signal?.aborted) return Promise.reject(new ShamirAbortError(signal.reason, false));
    const repeatable = isRepeatable(req as Record<string, unknown>);
    const call: Call = { signal, sent: false };
    return abortable(call, repeatable, this.numeric.send(req, (r, absent, ready) =>
      this.roundtrip(r, absent, repeatable, call, expectedResponse, ready, deadlineMs)));
  }

  /**
   * Run `req` over another carrier (the REST listener) with this session's
   * dictionaries: names go out as ids, the reply comes back named. The
   * carrier stamps `queryVersion` — the major the caller's REST session
   * negotiated — over the builder-embedded constant, or fills it in if omitted
   * on a request that declares it.
   */
  carry(
    req: object,
    transport: (body: Uint8Array) => Promise<Uint8Array>,
    queryVersion?: number,
  ): Promise<Reply> {
    return this.numeric.send(req, async (r, absent, ready) => {
      // Results arrive by operation slot; these carry the aliases back.
      const expected = deriveGrantExpectations((r as { batch?: object }).batch ?? {});
      return decodeDbReply(await transport(this.encode(r, absent, ready, queryVersion)), expected);
    });
  }

  /** Lowering attaches the `[repo, Inc]` scope table and turns field names into ids. */
  private encode(req: object, absent: AbsentNames, ready?: { op: string }, stampQueryVersion?: number): Uint8Array {
    const lowered = (ready ?? lowerForWire(this.dictionaries, req, absent)) as Record<string, unknown>;
    // The negotiated major wins over the builder's value and fills in an
    // omitted member (which would otherwise encode the legacy default 0).
    // Requests that do not declare the member are encoded unchanged.
    if (stampQueryVersion !== undefined
      && typeof lowered['op'] === 'string'
      && QUERY_VERSION_OPS.has(lowered['op'])) {
      lowered['query_version'] = stampQueryVersion;
    }
    return encodeDbRequest(lowered as never);
  }

  private roundtrip(
    req: object,
    absent: AbsentNames,
    repeatable: boolean,
    call: Call,
    expectedResponse: ExpectedResponse | undefined,
    ready?: { op: string },
    deadlineMs?: number,
  ): Promise<Reply> {
    if (this.terminalError !== undefined) return Promise.reject(this.terminalError);
    if (call.signal?.aborted) {
      return Promise.reject(new ShamirAbortError(call.signal.reason, call.sent && !repeatable));
    }
    const rid = this.nextRequestId++;

    return new Promise<Reply>((resolve, reject) => {
      // Register BEFORE sending to avoid missing a fast response.
      const expectedGrants = deriveGrantExpectations((req as { batch?: object }).batch ?? {});
      const slot: PendingRequest = {
        resolve, reject, expectedResponse, expectedGrants, request: req, repeatable, sent: false,
      };
      this.pending.set(rid, slot);
      call.drop = (error) => {
        if (this.pending.get(rid) !== slot) return;
        slot.dropped = true;
        this.takePending(rid);
        reject(error);
      };

      // Without a deadline a lost reply would hang the caller forever.
      const limit = deadlineMs ?? requestDeadline(this.requestTimeoutMs, req);
      if (limit > 0) {
        slot.timer = setTimeout(() => {
          if (this.pending.get(rid) === slot) {
            slot.dropped = true;
            this.pending.delete(rid);
            reject(new ShamirTimeoutError('request', limit, lostWrite(slot)));
          }
        }, limit);
        // Do not keep the Node event loop alive solely for this timer.
        (slot.timer as { unref?: () => void }).unref?.();
      }

      let body: Uint8Array;
      try {
        body = this.encode(req, absent, ready, this.session.queryVersion);
      } catch (err) {
        this.takePending(rid);
        reject(err instanceof Error ? err : new Error(String(err)));
        return;
      }

      let claimed = false;
      const op = async (): Promise<void> => {
        // Aborted or timed out while queued: nothing is sent, no sequence is used.
        if (slot.dropped) return;
        const sequence = this.sequence.claim();
        claimed = true;
        const frame = await signProofRequestFrame(
          this.platform,
          {
            handleDigest: this.session.handleDigest,
            generation: this.session.generation,
            connectionNonce: this.session.connectionNonce,
            generationNonce: this.session.generationNonce,
            sequence,
            requestId: rid,
            body,
          },
          this.session.holder,
        );
        // A keepalive timeout can make the channel terminal while signing is
        // suspended. Do not let that already-claimed request leave afterwards.
        if (this.terminalError !== undefined) throw this.terminalError;
        if (slot.dropped) {
          // Its sequence was claimed, so abandoning the frame leaves a gap.
          const lost = new ConnectionLostError('request abandoned after sequence claim', false);
          this.closed = true;
          this.fail(lost);
          throw lost;
        }
        // From this point a concurrent channel loss must account for the
        // frame being handed to the transport as potentially sent.
        slot.sent = true;
        call.sent = true;
        try {
          this.framer.send(encodeProofRequestFrame(frame.authenticatedBytes, frame.proof));
        } catch (err) {
          throw new ConnectionLostError(err, false);
        }
        // A send that left is the keepalive anchor; a failed one is not.
        this.lastSendAt = monotonicMs();
        // Back-pressure: the next request waits until this one was taken.
        const drained = this.framer.drained();
        if (drained !== undefined) await drained;
      };
      const run = this.sendChain.then(op, op); // never poison the chain
      this.sendChain = run.then(() => undefined, () => undefined);
      run.then(undefined, (err: unknown) => {
        this.takePending(rid); // no-op if already timed out
        // A claimed sequence that never left breaks the server's expectation:
        // end the connection rather than send a later frame with a gap.
        if (claimed && this.terminalError === undefined) {
          if (err instanceof ConnectionLostError) {
            this.closed = true;
            this.fail(err);
          } else {
            const terminal = Object.assign(
              new ShamirDbError('protocol_violation', 'request signing or send failed'),
              { unknownOutcome: false },
            );
            this.failPending(terminal);
            this.fail(terminal);
          }
        }
        reject(err instanceof Error ? err : new Error(String(err)));
      });
    });
  }

  /**
   * Route every inbound frame by its role: push → subscription router;
   * error/response with `rid` → that request; error without `rid` → fatal.
   */
  private async readLoop(): Promise<void> {
    for (;;) {
      let frameBytes: Uint8Array;
      try {
        frameBytes = await this.framer.recv();
      } catch (err) {
        this.closed = true;
        this.terminalError ??= new ConnectionLostError(err, false);
        this.rejectAll((slot) => new ConnectionLostError(err, lostWrite(slot)));
        this.endSubscriptions();
        return;
      }

      let frame: ServerSessionFrame;
      try {
        frame = decodeServerSessionFrame(frameBytes);
      } catch (err) {
        // A malformed frame (shape, role, arity, type, trailing bytes) is terminal.
        const fatal = Object.assign(
          new ShamirDbError(
            'protocol_violation',
            `malformed response frame: ${err instanceof Error ? err.message : String(err)}`,
          ),
          { unknownOutcome: false },
        );
        this.failPending(fatal);
        this.fail(fatal);
        return;
      }

      if (frame.kind === 'push') {
        // A throwing subscription handler must not escape: this loop is
        // started `void`-ed, and a rejection of it crashes Node.
        const envelope = toPushEnvelope(frame.push);
        try {
          // The router's false result is reserved for a terminal that could not
          // be retained. Ordinary handler failures remain local to the handler.
          if (!this.router.route(envelope)) {
            this.fail(new ConnectionLostError('terminal reservation budget exhausted before registration', false));
            return;
          }
        } catch {
          // A throwing subscription handler must not escape the reader loop.
        }
        continue;
      }

      if (frame.kind === 'error') {
        const { requestId: rid, error } = frame.frame;
        if (rid !== undefined) {
          const waiter = this.takePending(rid);
          if (waiter) waiter.reject(new ShamirServerError(error, lostWrite(waiter)));
          else this.safeUnrouted(frame);
          continue;
        }
        // An error that names no request ends the channel.
        const fatal = new ShamirServerError(error);
        this.rejectAll((slot) => (lostWrite(slot) ? new ShamirServerError(error, true) : fatal));
        this.fail(fatal);
        return;
      }

      const rid = frame.frame.requestId;
      const waiter = rid === undefined ? undefined : this.takePending(rid);
      if (waiter === undefined) {
        // rid-less or unknown (late/stale) reply.
        this.safeUnrouted(frame);
        continue;
      }
      this.settle(waiter, frame.frame.res);
    }
  }

  /** `onUnrouted` with the same no-escape rule as the push route. */
  private safeUnrouted(frame: ServerSessionFrame): void {
    try {
      this.onUnrouted(frame);
    } catch {
      // The observer's error stays with the observer.
    }
  }

  private settle(waiter: PendingRequest, res: Uint8Array): void {
    let dbResponse: Record<string, unknown>;
    try {
      dbResponse = decodeDbReply(res, waiter.expectedGrants);
    } catch (err) {
      // An `ActivityPage` root the decoder refuses is a malformed page;
      // anything else is not the reply that was asked for.
      waiter.reject(markReplyError(
        waiter.expectedResponse !== undefined
          ? isActivityPageWire(res)
            ? new ActivityProtocolError('shape_mismatch', 'activity page reply carries a malformed ActivityPage wire payload')
            : new ActivityProtocolError('unexpected_response', 'Expected a decodable activity page response')
          : err instanceof Error ? err : new Error(String(err)),
        waiter,
      ));
      return;
    }
    if (waiter.expectedResponse !== undefined) {
      const kind = dbResponse !== null && typeof dbResponse === 'object' && !Array.isArray(dbResponse)
        ? dbResponse.kind
        : undefined;
      if (kind !== waiter.expectedResponse && kind !== 'error') {
        waiter.reject(new ActivityProtocolError('unexpected_response', 'Expected an activity page response'));
        return;
      }
    } else if (
      dbResponse === null || typeof dbResponse !== 'object' ||
      Array.isArray(dbResponse) || typeof dbResponse.kind !== 'string'
    ) {
      waiter.reject(markReplyError(
        new ShamirDbError('protocol_violation', 'response is not a record with a string `kind`'),
        waiter,
      ));
      return;
    }
    if (dbResponse.kind === 'error' || dbResponse.kind === 'as_of_visibility_timeout') {
      // The numeric fault carries a code only; the prose is rendered locally.
      if (typeof responseFaultCode(dbResponse) !== 'string') {
        waiter.reject(markReplyError(
          new ShamirDbError('protocol_violation', 'error response is not a record with a string `code`'),
          waiter,
        ));
      } else {
        waiter.reject(refusedRequest(responseError(dbResponse), waiter.request, dbResponse));
      }
      return;
    }
    waiter.resolve(dbResponse);
  }

  /** Remove and return the slot of `rid`, clearing its timer. */
  private takePending(rid: number): PendingRequest | undefined {
    const waiter = this.pending.get(rid);
    if (waiter) {
      this.pending.delete(rid);
      if (waiter.timer !== undefined) clearTimeout(waiter.timer);
    }
    return waiter;
  }

  private rejectAll(error: (slot: PendingRequest) => Error): void {
    for (const waiter of this.pending.values()) {
      if (waiter.timer !== undefined) clearTimeout(waiter.timer);
      // A request that has not started on the serialized send chain must not
      // leave after the channel becomes terminal.
      waiter.dropped = true;
      waiter.reject(error(waiter));
    }
    this.pending.clear();
  }

  /** Reject every request with the terminal error; a lost write gets its own marked copy. */
  private failPending(terminal: ShamirDbError): void {
    this.rejectAll((slot) => (lostWrite(slot)
      ? Object.assign(new ShamirDbError(terminal.code, terminal.detail), { unknownOutcome: true })
      : terminal));
  }
}
