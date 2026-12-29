// `client.db(name)` is the facade of `@shamir/client` over this package's
// client: `run`, `query`, `batch`, `tx` and `runLive` are its own code. Only
// what it takes from a client is supplied here: the cursor and the pushes.

'use strict';

const { typed } = require('../errors.js');
const { toU64 } = require('../validate.js');

/** The clients their owner is closing: the end of their link is no loss. */
const closing = new WeakSet();
const closedByCaller = (client) => closing.add(client);

/**
 * A `SubscriptionRouter` of the SDK fed from the native queue of one client:
 * registering a subscription takes its pushes, unregistering stops taking them.
 */
function liveRouter({ SubscriptionRouter, native, client }) {
  const router = new SubscriptionRouter();
  const { register, unregister } = SubscriptionRouter.prototype;

  const pump = async (subId, id) => {
    try {
      for (;;) {
        const frame = await typed(native.nextPush.call(client, id));
        if (frame === null) break;
        router.route({
          push: frame.kind,
          sub: id,
          seq: frame.seq,
          ...(frame.data != null && { data: frame.data }),
          ...(frame.gapAt != null && { gap_at: frame.gapAt }),
        });
        if (frame.kind === 'closed' || frame.kind === 'slow_consumer') break;
      }
    } catch (error) {
      // A lost connection ends every iteration with its error.
      if (!closing.has(client)) router.end(error);
    }
    if (router.has(subId)) router.unregister(subId);
  };

  router.register = (subId, handler) => {
    const id = toU64(subId, 'subId');
    // Closed after the batch reply: the handle ends quietly, as in the SDK.
    if (closing.has(client)) {
      router.end();
      register.call(router, subId, handler);
      return;
    }
    native.openSubscription.call(client, id);
    register.call(router, subId, handler);
    pump(subId, id);
  };
  router.unregister = (subId) => {
    unregister.call(router, subId);
    native.closeSubscription.call(client, toU64(subId, 'subId'));
  };
  return router;
}

const databases = new WeakMap();

/** `sdk.Db` over `client`; `cursorOf(client, ...)` opens its cursors. */
function database({ sdk, client, name, cursorOf }) {
  let Database = databases.get(sdk);
  if (Database === undefined) {
    Database = class extends sdk.Db {
      #client;
      #cursorOf;

      constructor(owner, db, open) {
        super(owner, db);
        this.#client = owner;
        this.#cursorOf = open;
      }

      cursor(query, pageSize) {
        return this.#cursorOf(this.#client, this.name, query, pageSize);
      }
    };
    databases.set(sdk, Database);
  }
  return new Database(client, name, cursorOf);
}

module.exports = { liveRouter, database, closedByCaller };
