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
  // The SDK router exposes `has`, not its registered handler. Keep the exact
  // registration token here so an old pump cannot overflow or unregister a
  // replacement route for the same subscription id.
  const routes = new Map();

  const pump = async (subId, id, route) => {
    let expected = 0n;
    const ownsRoute = () => routes.get(id) === route && router.has(subId);
    const overflow = () => {
      if (!ownsRoute()) return false;
      const handler = route.handler;
      if (handler && typeof handler.onOverflow === 'function') {
        // SubscriptionHandle contains observer exceptions itself. Keep any
        // other handler exception local too: overflow is not a connection end.
        try { handler.onOverflow.call(handler); } catch {}
      }
      return true;
    };
    try {
      for (;;) {
        if (!ownsRoute()) break;
        const frame = await typed(native.nextPush.call(client, id));
        if (frame === null) break;
        if (frame.kind === 'overflow') {
          overflow();
          break;
        }
        // A forward jump is a local overflow, except when an explicit Gap
        // already reports the missing sequence. Repeated seqs (Gap then
        // Closed) are valid and are not forward jumps.
        if (frame.seq > expected && frame.kind !== 'gap') {
          overflow();
          break;
        }
        if (frame.seq >= expected) expected = frame.seq + 1n;
        if (!ownsRoute()) break;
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
    if (ownsRoute()) router.unregister(subId);
  };

  router.register = (subId, handler) => {
    const id = toU64(subId, 'subId');
    // Closed after the batch reply: the handle ends quietly, as in the SDK.
    if (closing.has(client)) {
      router.end();
      register.call(router, subId, handler);
      return;
    }
    const route = { handler };
    native.openSubscription.call(client, id, true);
    routes.set(id, route);
    register.call(router, subId, handler);
    // Registration can synchronously flush an early overflow and detach this
    // handler. Only start the pump if it still owns the route.
    if (routes.get(id) !== route || !router.has(subId)) return;
    pump(subId, id, route);
  };
  router.unregister = (subId) => {
    const id = toU64(subId, 'subId');
    routes.delete(id);
    unregister.call(router, subId);
    native.closeSubscription.call(client, id);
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
