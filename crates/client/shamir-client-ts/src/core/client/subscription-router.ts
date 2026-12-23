/**
 * SubscriptionRouter — demultiplexes push frames by exact sub id.
 *
 * Incoming push envelopes (role-3 session envelopes already validated
 * and classified by the shared envelope owner) are routed to registered
 * handlers. Frames
 * that arrive before a handler is registered are buffered and flushed
 * FIFO once the handler appears. Sub ids, sequences and gap positions
 * are exact u64 values (`SubId`: safe number or bigint) normalized
 * identically on every path — never a lossy `Number` projection.
 *
 * Bounds (report 451 §3): the early buffer keeps the per-sub cap of
 * 256 frames AND gains an aggregate cap of 1,024 buffered frames
 * across all subs; both drop NEW, mirroring the Rust client, and both
 * overflow paths are observable via `earlyDropped` / the
 * `onOverflow` hook. `clear()` detaches every handler (handlers wake
 * their waiters) and drops all buffers exactly once.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { PushEnvelope, SubId } from '../types/stream/subscribe.js';
import type { SubscriptionPush } from '../support/wire-dict/adapters/impl/c4k/subscription/push.js';
import { normalizeSubId, subIdsEqual } from '../support/wire-dict/adapters/impl/c4k/subscription/ids.js';

/** Decoded subscription event delivered to handlers. */
export interface SubscriptionEvent {
  kind: PushEnvelope['push'];
  seq: SubId;
  data?: Uint8Array;
  gap_at?: SubId;
}

/**
 * A registered consumer. The plain `(ev) => void` function form is
 * still accepted; the object form adds `onDetached`, called exactly
 * once when the router detaches the handler (terminal classification,
 * `clear()`, or another consumer replaced it) so waiters can be woken
 * instead of hanging.
 */
export type SubscriptionHandler =
  | ((ev: SubscriptionEvent) => void)
  | {
      onEvent(ev: SubscriptionEvent): void;
      /** `error` is set when the connection was lost, not closed by the caller. */
      onDetached?(error?: Error): void;
    };

/** Per-sub cap on the early-arrival buffer (drop NEW). */
const EARLY_BUFFER_CAP = 256;

/** Aggregate cap across ALL subs' early buffers (drop NEW). */
const EARLY_BUFFER_AGGREGATE_CAP = 1024;

function isDetachable(handler: SubscriptionHandler): handler is Exclude<SubscriptionHandler, (ev: SubscriptionEvent) => void> {
  return typeof handler !== 'function';
}

export class SubscriptionRouter {
  /** Maps sub_id to registered handler. */
  private handlers = new Map<SubId, SubscriptionHandler>();

  /** Buffers frames that arrived before the handler was registered. */
  private earlyBuffer = new Map<SubId, SubscriptionEvent[]>();

  /** Set once no further push can arrive. */
  private ended: { error: Error | undefined } | undefined;

  /** Total frames dropped by the per-sub or aggregate early cap. */
  private earlyDroppedCount = 0;

  /**
   * Optional overflow observer: called with (subId, totalDropped) when
   * either early cap drops a frame (drop-new is observable, per
   * report 451 §3).
   */
  onOverflow?: (subId: SubId, totalDropped: number) => void;

  /** Frames dropped by the early caps so far (observability). */
  get earlyDropped(): number {
    return this.earlyDroppedCount;
  }

  /** Register a handler for a subscription. Flushes any buffered early pushes FIFO. */
  register(subId: SubId, handler: SubscriptionHandler): void {
    const id = normalizeSubId(subId);
    const previous = this.handlers.get(id);
    this.handlers.set(id, handler);
    if (previous !== undefined && previous !== handler) {
      this.detach(id, previous);
    }
    const buffered = this.earlyBuffer.get(id);
    if (buffered) {
      this.earlyBuffer.delete(id);
      for (const ev of buffered) {
        // A handler may terminate itself mid-flush (e.g. a queued
        // terminal frame) — stop instead of double-registering it.
        if (this.handlers.get(id) !== handler) return;
        this.deliver(handler, ev);
      }
    }
    if (this.ended !== undefined && this.handlers.get(id) === handler) {
      this.handlers.delete(id);
      this.detach(id, handler, this.ended.error);
    }
  }

  /**
   * The connection is over: detach every handler, now and as it registers.
   * `error` is the loss; without it the caller closed. Frames already buffered
   * stay for their handler. The first call wins.
   */
  end(error?: Error): void {
    if (this.ended !== undefined) return;
    this.ended = { error };
    for (const [id, handler] of [...this.handlers]) {
      this.handlers.delete(id);
      this.detach(id, handler, error);
    }
  }

  /** Unregister a subscription handler (drops only THIS sub's buffer). */
  unregister(subId: SubId): void {
    const id = normalizeSubId(subId);
    const handler = this.handlers.get(id);
    this.handlers.delete(id);
    this.earlyBuffer.delete(id);
    if (handler !== undefined) this.detach(id, handler);
  }

  /** Route an incoming push frame. Returns true if handled/buffered. */
  route(envelope: PushEnvelope): boolean {
    const sub = normalizeSubId(envelope.sub);
    const ev: SubscriptionEvent = {
      kind: envelope.push,
      seq: normalizeSubId(envelope.seq),
      data: envelope.data,
      gap_at: envelope.gap_at === undefined ? undefined : normalizeSubId(envelope.gap_at),
    };
    const handler = this.handlers.get(sub);
    if (handler) {
      this.deliver(handler, ev);
      return true;
    }
    // Buffer early pushes (server may push before the handler registers).
    let buf = this.earlyBuffer.get(sub);
    if (!buf) {
      buf = [];
      this.earlyBuffer.set(sub, buf);
    }
    if (buf.length >= EARLY_BUFFER_CAP || this.earlyBufferedTotal() >= EARLY_BUFFER_AGGREGATE_CAP) {
      // Bounded backstop: drop NEW (mirrors the Rust client), observable.
      this.earlyDroppedCount += 1;
      // eslint-disable-next-line no-console
      console.warn(
        `SubscriptionRouter: early buffer full for sub=${String(sub)}, dropping push`,
      );
      this.onOverflow?.(sub, this.earlyDroppedCount);
      return true;
    }
    buf.push(ev);
    return true;
  }

  /** Whether a handler is registered for `subId`. */
  has(subId: SubId): boolean {
    return this.handlers.has(normalizeSubId(subId));
  }

  /** Clear all state, detaching every handler exactly once. */
  clear(): void {
    for (const [id, handler] of [...this.handlers]) {
      this.handlers.delete(id);
      this.detach(id, handler);
    }
    this.earlyBuffer.clear();
  }

  private deliver(handler: SubscriptionHandler, ev: SubscriptionEvent): void {
    if (isDetachable(handler)) handler.onEvent(ev);
    else handler(ev);
  }

  private detach(id: SubId, handler: SubscriptionHandler, error?: Error): void {
    if (isDetachable(handler)) handler.onDetached?.(error);
  }

  private earlyBufferedTotal(): number {
    let total = 0;
    for (const buf of this.earlyBuffer.values()) total += buf.length;
    return total;
  }
}

export { subIdsEqual };

/** Map the typed numeric push root onto the public named envelope shape. */
export function toPushEnvelope(push: SubscriptionPush): PushEnvelope {
  return {
    push: push.kind,
    sub: push.sub,
    seq: push.seq,
    ...(push.data !== undefined ? { data: push.data } : {}),
    ...(push.gapAt !== undefined ? { gap_at: push.gapAt } : {}),
  };
}
