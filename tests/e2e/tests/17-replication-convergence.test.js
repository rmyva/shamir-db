/**
 * Two-server replication convergence e2e (task #388).
 *
 * Unlike every other file in `tests/e2e/tests/`, this test does NOT run
 * solely against the shared `ctx.server`/`ctx.client` (which the orchestrator
 * treats as the LEADER here) — it also spins up a second, independent
 * `shamir-server` process (the FOLLOWER) via
 * `helpers/server.js::startServerWithReplication`, wires it up with a
 * `[replication]` ktav block, and drives BOTH nodes with their own
 * `ShamirClient` connections.
 *
 * Flow (per the #388 brief):
 *   1. LEADER (shared `ctx.server`/`ctx.client`, i.e. the bootstrap admin):
 *      create db `app` + repo `main` + table `items`; OPEN db/repo/table
 *      access (0o777, same pattern as 16-replication.test.js Scenario 1);
 *      create a `repl`/`replicator`-role user; create a `create_publication`
 *      exposing the `app/main` scope; write a few rows.
 *   2. FOLLOWER: start a second server with a `[replication]` block pointing
 *      at the leader's `repl` credentials. On the follower (its own
 *      bootstrap admin) create the SAME db/repo/table schema (apply_replicated
 *      writes into an EXISTING table — it does not create schema), then run
 *      an admin batch creating a `replication_profile` (pull stream over
 *      `app/main`) + a `create_subscription` bound to that profile and the
 *      leader's `tcp://host:port` + publication name.
 *   3. Poll the follower via its own client (`SELECT` over `items`) until it
 *      reports the same row count as the leader, within a window that
 *      comfortably covers the 10s `SubscriptionSupervisor` reconcile-tick
 *      (`crates/server/shamir-server/src/server/server_launcher.rs` —
 *      `REPL_RECONCILE_INTERVAL = Duration::from_secs(10)`) plus pull-loop
 *      latency.
 *   4. Increment: write more rows on the leader, confirm the follower catches
 *      up again.
 *
 * NodeMode (ReadOnly) gate on the follower is NOT exercised here: as of
 * 386-c, `ReplicationConfig` (`crates/server/shamir-server/src/config.rs`) has no
 * `node_mode` field yet — only `node_id` / `replicator_user` /
 * `replicator_password` / `server_name`. Left for a future task (see the
 * brief's Part B step 5 and this file's final comment block).
 *
 * IMPORTANT — MSVC/build requirement: this file spawns a SECOND real
 * `shamir-server` release binary and drives it with a second napi
 * `ShamirClient` connection. Like every other file here it requires
 * `npm run build` (cargo release binary + napi binding) on an MSVC host
 * before `npm test` can execute it. It has not been run in this sandbox
 * (non-MSVC); it was written and reviewed against
 * `helpers/server.js`/`16-replication.test.js` conventions and the current
 * `crates/query/shamir-query-types/src/admin/types/repl_ops.rs` wire shapes.
 */

'use strict';

const { ShamirClient } = require('@shamir/client-node');
const { ddl, admin, write, Query, replication } = require('@shamir/client');
const hmac = require('../helpers/hmac');
const { startServerWithReplication } = require('../helpers/server');

// SubscriptionSupervisor reconcile-tick (server_launcher.rs
// REPL_RECONCILE_INTERVAL). The poll window below MUST stay comfortably
// above this, or convergence checks will spuriously time out on a slow CI
// box that just missed one tick.
const RECONCILE_TICK_MS = 10_000;
const CONVERGENCE_TIMEOUT_MS = 30_000;
const CONVERGENCE_POLL_MS = 500;

module.exports = async function ({ client: leaderClient, server: leaderServer, test, assert, assertEq }) {
  // Use a file-unique db name (NOT the literal 'app') so this file's
  // schema setup doesn't collide with 16-replication.test.js, which runs
  // first against the SAME shared leader server and also creates 'app'.
  // Both nodes (leader + follower) use the same name because apply_replicated
  // writes into a pre-existing table of identical identity.
  const db = 'appconv';
  const repo = 'main';
  const table = 'items';

  const replUser = 'repl-conv';
  const replPw = 'repl-conv-password';
  const publicationName = 'pub_conv';
  const profileName = 'follower_profile';
  const subscriptionName = 'sub_to_leader';

  let follower = null;
  let followerClient = null;

  /** Count rows in `items` via a read-all through the given client. */
  async function countItems(client, targetDb) {
    const resp = await client.execute(targetDb, {
      id: 'count-items',
      queries: { q: Query.from(table).build() },
    });
    const records = resp.results && resp.results.q && resp.results.q.records;
    return Array.isArray(records) ? records.length : 0;
  }

  /** The record ids of `items` as the given client reads them, sorted. */
  async function itemIds(client) {
    const resp = await client.execute(db, {
      id: 'item-ids',
      queries: { q: Query.from(table).build() },
    });
    return resp.results.q.records.map((row) => row._id).sort();
  }

  /** The follower must hold the leader's records, not copies of their fields. */
  async function assertSameIds() {
    const leader = await itemIds(leaderClient);
    assert(
      leader.length > 0 && leader.every((id) => typeof id === 'string'),
      `leader rows carry no _id: ${JSON.stringify(leader)}`
    );
    assertEq(
      JSON.stringify(await itemIds(followerClient)),
      JSON.stringify(leader),
      'follower record ids differ from the leader'
    );
  }

  /** Insert `n` transactional rows into `items` on the leader, sku-numbered from `base`. */
  async function writeRows(base, n) {
    for (let i = base; i < base + n; i += 1) {
      const sku = `CONV-${i}`;
      // `transactional` is a BatchRequest-level flag (see batch_request.rs),
      // not a per-op field — the prior hand-rolled `{ transactional: true,
      // set, key, value }` shape carried it on the op object, where `SetOp`
      // (no `deny_unknown_fields`) silently dropped it on deserialize.
      // `write.upsert` reproduces the exact same effective wire shape
      // (`{ set, key, value }`) — same fix as 16-replication.test.js.
      // eslint-disable-next-line no-await-in-loop
      await leaderClient.execute(db, {
        id: `conv-write-${i}`,
        queries: {
          w: write.upsert(table, { sku }, { sku, qty: i }),
        },
      });
    }
  }

  /** Poll `countItems(followerClient, db)` until it reaches `target` or times out. */
  async function waitForFollowerCount(target) {
    const deadline = Date.now() + CONVERGENCE_TIMEOUT_MS;
    let last = -1;
    while (Date.now() < deadline) {
      // eslint-disable-next-line no-await-in-loop
      last = await countItems(followerClient, db);
      if (last >= target) return last;
      // eslint-disable-next-line no-await-in-loop
      await new Promise((r) => setTimeout(r, CONVERGENCE_POLL_MS));
    }
    return last;
  }

  test('setup: leader creates app/main/items, opens access, publishes, writes rows', async () => {
    await leaderClient.execute('default', {
      id: 'conv-setup-db',
      queries: { mk: ddl.createDb(db) },
    });
    await leaderClient.execute(db, {
      id: 'conv-setup-schema',
      queries: {
        r: ddl.createRepo(repo),
        t: ddl.createTable(table, { repo }),
      },
    });

    // OPEN db + repo + table (0o777) — same pattern as 16-replication.test.js
    // Scenario 1 — so the non-superuser `replicator`-role session can read
    // via the normal Shomer DAC path. `chmod` is HMAC-gated, so the tag is
    // built by `admin.chmod` via the shared `signerFor` adapter.
    const MODE_777 = 0o777;
    const leaderSigner = hmac.signerFor(leaderClient);
    await leaderClient.execute(db, {
      id: 'conv-chmod-db',
      queries: { c: admin.chmod(leaderSigner, admin.refDatabase(db), MODE_777) },
    });
    await leaderClient.execute(db, {
      id: 'conv-chmod-repo',
      queries: { c: admin.chmod(leaderSigner, admin.refStore(db, repo), MODE_777) },
    });
    await leaderClient.execute(db, {
      id: 'conv-chmod-table',
      queries: { c: admin.chmod(leaderSigner, admin.refTable(db, repo, table), MODE_777) },
    });

    await leaderClient.createScramUser(replUser, replPw, []);
    await leaderClient.setReplicator(replUser, true);

    // Declare the leader's publication — the set of scopes downstream
    // subscribers may pull (repl_ops.rs::CreatePublicationOp).
    await leaderClient.execute(db, {
      id: 'conv-create-publication',
      queries: {
        p: replication.publication(publicationName, [replication.replScope(db, { repo })]),
      },
    });

    await writeRows(0, 3);
  });

  test('follower converges to the leader row count after the reconcile tick', async () => {
    follower = await startServerWithReplication({
      nodeId: 'follower-1',
      replicatorUser: replUser,
      replicatorPassword: replPw,
      serverName: 'localhost',
    });

    followerClient = await ShamirClient.connect({
      host: follower.host,
      port: follower.port,
      serverName: 'localhost',
      username: follower.user,
      password: follower.password,
      acceptNewHost: true,
    });

    // The follower must have the SAME schema locally — apply_replicated
    // writes into an EXISTING table, it does not create schema on the fly.
    await followerClient.execute('default', {
      id: 'conv-follower-db',
      queries: { mk: ddl.createDb(db) },
    });
    await followerClient.execute(db, {
      id: 'conv-follower-schema',
      queries: {
        r: ddl.createRepo(repo),
        t: ddl.createTable(table, { repo }),
      },
    });

    // Declarative catalogue on the follower (shamir_query_builder::ddl::
    // replication:: shapes, per repl_ops.rs): a replication_profile with a
    // single pull/read_only stream over app/main, then a subscription bound
    // to it, targeting the leader's tcp host:port + publication name.
    const upstream = `tcp://${leaderServer.host}:${leaderServer.port}`;
    await followerClient.execute(db, {
      id: 'conv-follower-subscribe',
      queries: {
        cp: replication.replicationProfile(profileName, [
          replication.replStream(replication.replScope(db, { repo }), 'pull', 'read_only'),
        ]),
        cs: replication.subscription(subscriptionName, {
          upstream,
          publication: publicationName,
          profile: profileName,
        }),
      },
    });

    // Poll window MUST exceed the 10s reconcile-tick (the subscription was
    // just created at runtime — the supervisor picks it up on its next
    // reconcile() pass, then the pull-loop still needs to fetch+apply).
    assert(
      CONVERGENCE_TIMEOUT_MS > RECONCILE_TICK_MS,
      'convergence timeout must exceed the reconcile tick'
    );

    const leaderCount = await countItems(leaderClient, db);
    assertEq(leaderCount, 3, `expected 3 seeded rows on leader, got ${leaderCount}`);

    const followerCount = await waitForFollowerCount(leaderCount);
    assertEq(
      followerCount,
      leaderCount,
      `follower did not converge to leader row count within ${CONVERGENCE_TIMEOUT_MS}ms`
    );
    await assertSameIds();
  });

  test('increment: follower catches up after more leader writes', async () => {
    await writeRows(3, 2);

    const leaderCount = await countItems(leaderClient, db);
    assertEq(leaderCount, 5, `expected 5 rows on leader after increment, got ${leaderCount}`);

    const followerCount = await waitForFollowerCount(leaderCount);
    assertEq(
      followerCount,
      leaderCount,
      `follower did not catch up to incremented leader row count within ${CONVERGENCE_TIMEOUT_MS}ms`
    );
    await assertSameIds();
  });

  // ---------------------------------------------------------------------
  // NOTE — read-only gate (brief Part B step 5): NOT exercised here.
  // `ReplicationConfig` (crates/server/shamir-server/src/config.rs, as of 386-c)
  // has no `node_mode` field — only node_id/replicator_user/
  // replicator_password/server_name. Wiring `NodeMode::ReadOnly` into the
  // follower's ktav config (and asserting a client write on the follower
  // fails with `read_only_replica`) is left for a future task once that
  // config field is added.
  // ---------------------------------------------------------------------

  test('teardown: stop follower client + server', async () => {
    if (followerClient) {
      try {
        await followerClient.close();
      } catch (_) {
        /* best-effort */
      }
    }
    if (follower) {
      await follower.stop();
    }
  });
};
