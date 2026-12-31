/**
 * SubscriptionHandle — async-iterable stream for a single subscription.
 *
 * Created by the batch execution layer when a subscribe op returns a sub_id.
 * Wraps a registration in the SubscriptionRouter and exposes events as an
 * AsyncIterableIterator.
 *
 * The stream defaults to a 256-event queue; callers may request another
 * bounded queue. Server terminal pushes bypass the data queue limit.

 * PLATFORM-AGNOSTIC.
 */

import type { SubscriptionRouter, SubscriptionEvent } from './subscription-router.js';
import type { ShamirClient } from './client.js';
import type { SubId } from '../types/stream/subscribe.js';
import { normalizeSubId } from '../support/wire-dict/adapters/impl/c4k/subscription/ids.js';
import {
  decodeSubscriptionData,
  type SubscriptionData,
} from '../support/wire-dict/adapters/impl/c4k/subscription/data.js';
import { Batch } from '../builders/write/batch.js';
import { unsubscribeOp } from '../builders/stream/subscribe.js';
import { SubscriptionOverflowError } from '../support/errors.js';

/** Queued resolve callback for the next() promise. */
interface Waiter {
  resolve: (value: IteratorResult<SubscriptionEvent>) => void;
  reject: (error: Error) => void;
}

/** Live queue cap, unless a caller chooses another finite bound. */
const LIVE_QUEUE_CAP = 256;

/**
 * A live subscription handle. Implements AsyncIterableIterator so it can
 * be used with `for await...of`. Calling `.unsubscribe()` sends an
 * unsubscribe op and closes the stream.
 */
export class SubscriptionHandle implements AsyncIterableIterator<SubscriptionEvent> {
  private readonly queue: SubscriptionEvent[] = [];
  private readonly waiters: Waiter[] = [];
  private done = false;
  /** The loss that ended the stream, until one `next()` has reported it. */
  private failure: Error | undefined;
  private droppedCount = 0;
  /** Final server marker kept separately from ordinary queue events. */
  private pendingTerminalFrame: SubscriptionEvent | undefined;
  private serverEnded = false;
  /** The one unsubscribe request in flight; concurrent calls share it. */
  private unsubscribing: Promise<void> | undefined;
  /** This handle itself unregistered its route (local stop, not a server end). */
  private localStop = false;
  private stopped = false;
  /** Event queue bound chosen for this live stream. */
  readonly maxQueuedEvents: number;

  /** Optional observer notified whenever an event is refused by the bound. */
  onOverflow?: (totalDropped: number) => void;

  /** Count of ordinary events refused after the queue bound is reached. */
  get dropped(): number {
    return this.droppedCount;
  }

  constructor(
    readonly subId: SubId,
    private readonly router: SubscriptionRouter,
    private readonly client?: ShamirClient,
    private readonly db?: string,
    private readonly namer?: (data: Uint8Array) => Promise<Record<string, unknown>>,
    maxQueuedEvents = LIVE_QUEUE_CAP,
  ) {
    if (!Number.isSafeInteger(maxQueuedEvents) || maxQueuedEvents < 1 || maxQueuedEvents > 65_536) {
      throw new RangeError('maxQueuedEvents must be an integer from 1 through 65536');
    }
    this.maxQueuedEvents = maxQueuedEvents;
    this.router.register(subId, {
      onEvent: (ev) => this.push(ev),
      onDetached: (error) => this.onDetached(error),
    });
  }

  /**
   * Router-side detach (`clear()`, connection end, or another handle
   * replaced this one). The router removes the handler from its map (or
   * replaces it) BEFORE notifying, so a route that still exists for this
   * id belongs to the replacement — finish this stream only and leave
   * the route alone. Otherwise (clear(), connection end) unregister the
   * owner's route as before. A detach caused by THIS handle's own
   * `close()` (the router fires `onDetached` from `unregister`) is a
   * local stop: the server still owns the subscription, so it must not
   * set `serverEnded` — `unsubscribe()` still has an op to send
   * (report b25).
   */
  private onDetached(error?: Error): void {
    if (this.localStop) return;
    if (this.router.has(this.subId)) {
      this.finish(error);
    } else {
      // clear() or a connection end: no server-side unsubscribe is needed.
      this.serverEnded = error === undefined;
      this.close(error);
    }
  }

  /**
   * Typed inner-data decoder over a push's raw `data` bin (additive —
   * the raw `Uint8Array` stays on the event for existing callers).
   * Returns `undefined` for events that carry no data bin.
   */
  decodeData(ev: SubscriptionEvent): SubscriptionData | undefined {
    if (ev.data === undefined) return undefined;
    return decodeSubscriptionData(ev.data);
  }

  /**
   * The push's data with field names, as the Rust and Node clients deliver it.
   * `undefined` for an event without data, or a handle built without a namer.
   */
  async nameData(ev: SubscriptionEvent): Promise<Record<string, unknown> | undefined> {
    if (ev.data === undefined || this.namer === undefined) return undefined;
    return this.namer(ev.data);
  }

  private push(ev: SubscriptionEvent): void {
    if (this.done) return;
    if (ev.kind === 'closed') {
      this.serverEnded = true;
      this.queue.length = 0;
      this.pendingTerminalFrame = undefined;
      this.close();
      return;
    }
    if (ev.kind === 'slow_consumer') {
      this.serverEnded = true;
      const waiter = this.waiters.shift();
      if (waiter) waiter.resolve({ value: ev, done: false });
      else if (this.queue.length < this.maxQueuedEvents) this.queue.push(ev);
      else this.pendingTerminalFrame = ev;
      this.close();
      return;
    }
    const waiter = this.waiters.shift();
    if (waiter) {
      waiter.resolve({ value: ev, done: false });
    } else if (this.queue.length < this.maxQueuedEvents) {
      this.queue.push(ev);
    } else {
      this.droppedCount += 1;
      this.onOverflow?.(this.droppedCount);
      this.close(new SubscriptionOverflowError(this.maxQueuedEvents));
    }
  }

  /**
   * Terminal close preserves prior queued events before resolving done.
   */
  private close(error?: Error): void {
    if (this.done) return;
    this.finish(error);
    // Mark the self-inflicted detach BEFORE unregistering: the router
    // notifies `onDetached` synchronously inside `unregister`.
    this.localStop = true;
    this.router.unregister(normalizeSubId(this.subId));
  }

  private stop(): void {
    this.stopped = true;
    this.queue.length = 0;
    this.pendingTerminalFrame = undefined;
    this.failure = undefined;
    this.close();
  }

  /** Notification-local finishing: mark done and wake every waiter. */
  private finish(error?: Error): void {
    if (this.done) return;
    this.done = true;
    this.failure = error;
    for (const w of [...this.waiters]) {
      const queued = this.queue.shift();
      if (queued !== undefined) {
        w.resolve({ value: queued, done: false });
      } else if (this.pendingTerminalFrame !== undefined) {
        const terminal = this.pendingTerminalFrame;
        this.pendingTerminalFrame = undefined;
        w.resolve({ value: terminal, done: false });
      } else if (this.failure !== undefined) {
        w.reject(this.takeFailure()!);
      } else {
        w.resolve({ value: undefined as unknown as SubscriptionEvent, done: true });
      }
    }
    this.waiters.length = 0;
  }

  private takeFailure(): Error | undefined {
    const failure = this.failure;
    this.failure = undefined;
    return failure;
  }

  next(): Promise<IteratorResult<SubscriptionEvent>> {
    const queued = this.queue.shift();
    if (queued !== undefined) return Promise.resolve({ value: queued, done: false });
    if (this.pendingTerminalFrame !== undefined) {
      const terminal = this.pendingTerminalFrame;
      this.pendingTerminalFrame = undefined;
      return Promise.resolve({ value: terminal, done: false });
    }
    const failure = this.takeFailure();
    if (failure !== undefined) return Promise.reject(failure);
    if (this.done) {
      return Promise.resolve({ value: undefined as unknown as SubscriptionEvent, done: true });
    }
    return new Promise((resolve, reject) => {
      this.waiters.push({ resolve, reject });
    });
  }

  /**
   * Send an unsubscribe op to the server and close the stream.
   * Requires the handle to have been created with client+db context.
   * The id keeps its exact u64 width end to end.
   */
  async unsubscribe(): Promise<void> {
    if (this.unsubscribing !== undefined) return this.unsubscribing;
    if (this.serverEnded || !this.client || !this.db) {
      this.close();
      return;
    }
    // Local `close()`, the stop function of `on()`, or `return()`/`throw()`
    // does not end this: the server still owns the subscription.
    const request = async (): Promise<void> => {
      await Batch.create()
        .add('_unsub', unsubscribeOp(this.subId))
        .execute(this.client!, this.db!);
      this.serverEnded = true;
      this.localStop = false; // the confirmed server end, not a local stop
      this.close();
    };
    this.unsubscribing = request();
    try {
      await this.unsubscribing;
    } catch (error) {
      // A failed request stays retryable: the stream stays open.
      this.unsubscribing = undefined;
      throw error;
    }
  }

  /** Callback-style listener as an alternative to async iteration. */
  on(handler: (ev: SubscriptionEvent) => void): () => void {
    const loop = async () => {
      for (;;) {
        // A lost connection ends the callbacks; the calls report it themselves.
        const step = await this.next().catch(() => undefined);
        if (this.stopped || step === undefined || step.done) return;
        try {
          handler(step.value);
        } catch (error) {
          this.stop();
          throw error;
        }
      }
    };
    // What the handler throws stays unhandled, as any callback's error.
    void loop();
    return () => this.stop();
  }

  return(): Promise<IteratorResult<SubscriptionEvent>> {
    this.failure = undefined;
    this.stop();
    return Promise.resolve({ value: undefined as unknown as SubscriptionEvent, done: true });
  }

  throw(): Promise<IteratorResult<SubscriptionEvent>> {
    this.failure = undefined;
    this.stop();
    return Promise.resolve({ value: undefined as unknown as SubscriptionEvent, done: true });
  }

  [Symbol.asyncIterator](): AsyncIterableIterator<SubscriptionEvent> {
    return this;
  }
}
