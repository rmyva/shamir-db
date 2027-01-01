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
 * across all subs, plus 32 MiB of data; all drop NEW, mirroring the Rust
 * client, and are observable via `earlyDropped` / the `onOverflow` hook.
 * Each affected sub keeps one bounded overflow mark; if that mark budget
 * fills, a global conservative mark prevents further unregistered buffering.
 * A late handler is notified after its retained prefix.
 * An unregistered sub id keeps a mark (the latest 1,024): its late frames
 * are discarded outside the budget until it is registered again.
 * `clear()` detaches every handler (handlers wake their waiters) and drops
 * all buffers and marks exactly once.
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
      /** Called after an early-buffer prefix if the router had to drop pushes. */
      onOverflow?(): void;
      /** `error` is set when the connection was lost, not closed by the caller. */
      onDetached?(error?: Error): void;
    };

/** Per-sub cap on the early-arrival buffer (drop NEW). */
const EARLY_BUFFER_CAP = 256;

/** Aggregate cap across ALL subs' early buffers (drop NEW). */
const EARLY_BUFFER_AGGREGATE_CAP = 1024;

/** Bytes of `data` held by all early buffers together. */
const EARLY_BUFFER_BYTES_CAP = 32 * 1024 * 1024;

/** Closed-subscription marks kept; the oldest goes first. */
const CLOSED_MARKS_CAP = 1024;

function isDetachable(handler: SubscriptionHandler): handler is Exclude<SubscriptionHandler, (ev: SubscriptionEvent) => void> {
  return typeof handler !== 'function';
}

/**
 * @internal Used by the Node binding via the client's `subscriptions` getter;
 * not part of the public API. The export itself stays (the Node binding
 * reaches it); new code should use the client surface instead.
 */
export class SubscriptionRouter {
  /** Maps sub_id to registered handler. */
  private handlers = new Map<SubId, SubscriptionHandler>();

  /** Buffers frames that arrived before the handler was registered. */
  private earlyBuffer = new Map<SubId, SubscriptionEvent[]>();

  /** Frames and data bytes held in `earlyBuffer`. */
  private earlyFrames = 0;
  private earlyBytes = 0;
  /** Bounded ids whose early prefix has a known gap. */
  private earlyOverflowSubs = new Set<SubId>();

  /** Whether untracked early overflows require conservative overflow reporting. */
  private overflowAllEarly = false;

  /** Unregistered sub ids, oldest first. */
  private closedSubs = new Set<SubId>();
  private earlyTerminals = new Map<SubId, SubscriptionEvent>();
  private terminalOnlySubs = new Set<SubId>();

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
    const terminal = this.takeTerminal(id);
    const overflowed = this.earlyOverflowSubs.delete(id) || this.overflowAllEarly;
    this.closedSubs.delete(id);
    this.handlers.set(id, handler);
    if (previous !== undefined && previous !== handler) {
      this.detach(id, previous);
    }
    const buffered = this.earlyBuffer.get(id);
    if (buffered) {
      this.dropEarly(id);
      for (const ev of buffered) {
        // A handler may terminate itself mid-flush (e.g. a queued
        // terminal frame) — stop instead of double-registering it.
        if (this.handlers.get(id) !== handler) return;
        this.deliver(handler, ev);
      }
    }
    if (overflowed && this.handlers.get(id) === handler && isDetachable(handler)) {
      handler.onOverflow?.();
    }
    if (terminal !== undefined && this.handlers.get(id) === handler) this.deliver(handler, terminal);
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

  /** Unregister a subscription handler: drops its buffer and marks the id closed. */
  unregister(subId: SubId): void {
    const id = normalizeSubId(subId);
    const handler = this.handlers.get(id);
    this.handlers.delete(id);
    this.dropEarly(id);
    this.earlyOverflowSubs.delete(id);
    this.takeTerminal(id);
    this.closedSubs.delete(id);
    this.closedSubs.add(id);
    if (this.closedSubs.size > CLOSED_MARKS_CAP) {
      this.closedSubs.delete(this.closedSubs.values().next().value!);
    }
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
    if (this.earlyOverflowSubs.has(sub)) {
      this.earlyDroppedCount += 1;
      this.onOverflow?.(sub, this.earlyDroppedCount);
      return true;
    }
    if (handler) {
      this.deliver(handler, ev);
      return true;
    }
    if (this.overflowAllEarly) {
      this.earlyDroppedCount += 1;
      this.onOverflow?.(sub, this.earlyDroppedCount);
      return true;
    }
    if (this.closedSubs.has(sub) || this.earlyTerminals.has(sub)) return true;
    if (ev.kind === 'closed' || ev.kind === 'slow_consumer') {
      this.rememberTerminal(sub, ev);
      return true;
    }
    // Buffer early pushes (server may push before the handler registers).
    // The limits are checked before an entry is created.
    const buf = this.earlyBuffer.get(sub);
    const bytes = ev.data?.length ?? 0;
    if (
      (buf?.length ?? 0) >= EARLY_BUFFER_CAP
      || this.earlyFrames >= EARLY_BUFFER_AGGREGATE_CAP
      || this.earlyBytes + bytes > EARLY_BUFFER_BYTES_CAP
    ) {
      // Bounded backstop: drop NEW (mirrors the Rust client), observable.
      // Keep one bounded mark per affected id so a later handle reports the
      // gap after its retained prefix instead of silently appearing complete.
      if (this.earlyOverflowSubs.size < EARLY_BUFFER_AGGREGATE_CAP) {
        this.earlyOverflowSubs.add(sub);
      } else {
        // The id set is bounded. Once full, stop buffering unregistered ids
        // and conservatively report overflow to later registrations.
        this.overflowAllEarly = true;
      }
      this.earlyDroppedCount += 1;
      this.onOverflow?.(sub, this.earlyDroppedCount);
      return true;
    }
    if (buf) buf.push(ev);
    else this.earlyBuffer.set(sub, [ev]);
    this.earlyFrames += 1;
    this.earlyBytes += bytes;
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
    this.earlyOverflowSubs.clear();
    this.overflowAllEarly = false;
    this.earlyFrames = 0;
    this.earlyBytes = 0;
    this.closedSubs.clear();
    this.earlyTerminals.clear();
    this.terminalOnlySubs.clear();
  }

  private takeTerminal(id: SubId): SubscriptionEvent | undefined {
    const terminal = this.earlyTerminals.get(id);
    if (terminal === undefined) return undefined;
    this.earlyTerminals.delete(id);
    if (this.terminalOnlySubs.has(id)) this.terminalOnlySubs.delete(id);
    this.earlyBytes -= terminal.data?.length ?? 0;
    return terminal;
  }

  private rememberTerminal(id: SubId, event: SubscriptionEvent): void {
    const hasEarly = this.earlyBuffer.has(id);
    const dataBytes = event.data?.length ?? 0;
    const terminal: SubscriptionEvent = this.earlyBytes + dataBytes <= EARLY_BUFFER_BYTES_CAP
      ? event
      : { ...event, data: undefined };
    this.earlyTerminals.set(id, terminal);
    if (terminal.data !== undefined) this.earlyBytes += dataBytes;
    if (!hasEarly && !this.terminalOnlySubs.has(id)) {
      this.terminalOnlySubs.add(id);
      if (this.terminalOnlySubs.size > CLOSED_MARKS_CAP) {
        const oldest = this.terminalOnlySubs.values().next().value!;
        this.terminalOnlySubs.delete(oldest);
        this.takeTerminal(oldest);
      }
    }
  }

  private deliver(handler: SubscriptionHandler, ev: SubscriptionEvent): void {
    if (isDetachable(handler)) handler.onEvent(ev);
    else handler(ev);
  }

  private detach(id: SubId, handler: SubscriptionHandler, error?: Error): void {
    if (!isDetachable(handler)) return;
    // Called from the `void`-ed reader on a lost connection: a throw here would
    // crash Node and leave the other handlers attached.
    try {
      handler.onDetached?.(error);
    } catch (thrown) {
      console.warn(`subscription ${String(id)}: onDetached threw`, thrown);
    }
  }

  private dropEarly(id: SubId): void {
    const buf = this.earlyBuffer.get(id);
    if (buf === undefined) return;
    this.earlyBuffer.delete(id);
    this.earlyFrames -= buf.length;
    for (const ev of buf) this.earlyBytes -= ev.data?.length ?? 0;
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
