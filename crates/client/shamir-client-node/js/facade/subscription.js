// The pushes of one subscription, pulled from the native queue and named by
// the lowering of `@shamir/client`.

'use strict';

const { typed } = require('../errors.js');
const { publicNumbers, loadSdk } = require('../numeric.js');

const DONE = Object.freeze({ done: true, value: undefined });

/**
 * A live subscription. `next()` resolves to `{ done, value }`; iterating with
 * `for await` and leaving the loop unsubscribes.
 *
 * A slow reader: up to 256 pushes wait in the client, a further one is dropped
 * while the connection keeps being read, so the server does not notice. The
 * next delivered push then says how many are gone in `missed`; read the data
 * again, or resubscribe with `fromVersion`.
 */
class Subscription {
  #native;
  #client;
  #db;
  #id;
  #name;
  #expected = 0n;
  #dropped = 0n;
  #done = false;
  #tail = Promise.resolve();

  constructor({ native, client, db, id, name }) {
    this.#native = native;
    this.#client = client;
    this.#db = db;
    this.#id = id;
    this.#name = name;
  }

  get subId() {
    return publicNumbers(this.#id);
  }

  /** Pushes lost so far, counted when the next one arrives (see `missed`). */
  get dropped() {
    return publicNumbers(this.#dropped);
  }

  /** Callback form of the iteration; returns the stop function, which closes. */
  on(handler) {
    const loop = async () => {
      for (;;) {
        // As in `@shamir/client`, an ended connection ends the callbacks.
        const step = await this.next().catch(() => undefined);
        if (step === undefined) return this.close();
        if (step.done) return;
        try {
          handler(step.value);
        } catch (error) {
          this.close();
          throw error;
        }
      }
    };
    // What the handler throws stays unhandled, as any callback's error.
    void loop();
    return () => this.close();
  }

  next() {
    const pull = () => this.#pull();
    this.#tail = this.#tail.then(pull, pull);
    return this.#tail;
  }

  async #pull() {
    if (this.#done) return DONE;
    const frame = await typed(this.#native.nextPush.call(this.#client, this.#id));
    if (frame === null || frame.kind === 'closed') {
      this.close();
      return DONE;
    }
    const missed = frame.seq > this.#expected ? frame.seq - this.#expected : 0n;
    this.#expected = frame.seq + 1n;
    this.#dropped += missed;
    const value = {
      kind: frame.kind,
      seq: publicNumbers(frame.seq),
      missed: publicNumbers(missed),
    };
    if (frame.gapAt != null) value.gapAt = publicNumbers(frame.gapAt);
    if (frame.data != null) value.data = publicNumbers(await this.#name(frame.data));
    // The server has ended a subscription it found too slow.
    if (frame.kind === 'slow_consumer') this.close();
    return { done: false, value };
  }

  /** Stop taking pushes here; the server keeps sending until `unsubscribe`. */
  close() {
    this.#done = true;
    this.#native.closeSubscription.call(this.#client, this.#id);
  }

  /** End the subscription on the server, then here. */
  async unsubscribe() {
    if (this.#done) return;
    const { Batch, unsubscribeOp } = await loadSdk();
    const batch = Batch.create('unsubscribe').add('unsubscribe', unsubscribeOp(this.#id)).build();
    try {
      await this.#client.execute(this.#db, batch);
    } finally {
      this.close();
    }
  }

  async return() {
    await this.unsubscribe();
    return DONE;
  }

  /** Stops taking pushes here, as `throw` of `@shamir/client`. */
  async throw() {
    this.close();
    return DONE;
  }

  [Symbol.asyncIterator]() {
    return this;
  }
}

module.exports = { Subscription };
