/**
 * Multiple INDEPENDENT queries in a single batch — proves the planner
 * groups them in one parallel stage and the response keeps them keyed
 * by alias.
 */

'use strict';

const { ShamirDbError } = require('@shamir/client-node');
const { Query, write, Batch, subscribe } = require('@shamir/client');

module.exports = async function ({ client, fixtures, test, assert, assertEq, assertThrows }) {
  let db;

  test('setup: db with three tables', async () => {
    db = await fixtures.setupDb(client, 'multi', ['users', 'orders', 'products']);
    await fixtures.seed(client, db, 'users', [
      { id: 'u1', name: 'Alice' },
      { id: 'u2', name: 'Bob' },
    ]);
    await fixtures.seed(client, db, 'orders', [
      { id: 'o1', user_id: 'u1', total: 100 },
      { id: 'o2', user_id: 'u2', total: 50 },
      { id: 'o3', user_id: 'u1', total: 250 },
    ]);
    await fixtures.seed(client, db, 'products', [
      { id: 'p1', name: 'Widget', price: 9.99 },
      { id: 'p2', name: 'Gear', price: 14.5 },
      { id: 'p3', name: 'Sprocket', price: 22.0 },
      { id: 'p4', name: 'Bolt', price: 0.5 },
    ]);
  });

  test('three independent reads return correct counts', async () => {
    const resp = await client.execute(db, {
      id: 'multi-read',
      queries: {
        u: Query.from('users').build(),
        o: Query.from('orders').build(),
        p: Query.from('products').build(),
      },
    });
    assertEq(Object.keys(resp.results).length, 3);
    assertEq(resp.results.u.records.length, 2);
    assertEq(resp.results.o.records.length, 3);
    assertEq(resp.results.p.records.length, 4);
  });

  test('execution_plan groups independent queries into one stage', async () => {
    const resp = await client.execute(db, {
      id: 'stages',
      queries: {
        u: Query.from('users').build(),
        o: Query.from('orders').build(),
        p: Query.from('products').build(),
      },
    });
    const plan = resp.execution_plan;
    assert(Array.isArray(plan), 'plan must be array');
    // No `$query` deps → single stage with all three aliases.
    assertEq(plan.length, 1, `expected 1 stage, got ${plan.length}: ${JSON.stringify(plan)}`);
    const stage = [...plan[0]].sort();
    assertEq(stage.length, 3);
  });

  test('mixed read + write in one batch', async () => {
    const resp = await client.execute(db, {
      id: 'mixed',
      queries: {
        ins: write.insert('products', { id: 'p5', name: 'Nut', price: 0.3 }),
        rd: Query.from('users').build(),
      },
    });
    assert(resp.results.ins, 'ins result present');
    assert(resp.results.rd, 'rd result present');
    assertEq(resp.results.rd.records.length, 2);
  });

  test('return_all=false shrinks the response', async () => {
    const resp = await client.execute(db, {
      id: 'no-return',
      queries: {
        s: write.upsert('users', { id: 'u3' }, { id: 'u3', name: 'Carol' }),
        keep: Query.from('users').build(),
      },
      return_all: false,
    });
    // `keep` is a leaf alias the planner kept; `s` may not appear.
    assert(resp.results.keep, 'leaf alias kept');
  });

  // Grant-only subscription leg through the REAL addon boundary — no push
  // iterator, no stream consumption: the grant/unsubscribe round trip of
  // `client.execute(db, Batch …build())`.
  test('grant-only subscription leg: named grant by alias, no fabricated records', async () => {
    let subId;
    try {
      const resp = await client.execute(
        db,
        Batch.create('grant-leg')
          .subscribe('sub', { store: 'main', table: 'users' })
          .add('rd', Query.from('users').build())
          .build()
      );
      assert(!(resp instanceof Buffer), 'execute must decode, never return an error Buffer');
      assert(resp.results.sub, 'sub alias present');
      assertEq(resp.results.sub.records.length, 0, 'grant alias carries no records');
      const grant = resp.results.sub.value;
      assert(grant, 'grant value present');
      assertEq(grant.subscriptionGrant, true);
      assertEq(grant.sourcesCount, 1);
      assertEq(typeof grant.sub, 'number', 'granted sub id is a safe number');
      assert(grant.error === undefined, 'granted alias carries no error text');
      // The two seeded users and the one `return_all=false` upserted.
      assertEq(resp.results.rd.records.length, 3, 'independent read unaffected');
      subId = grant.sub;

      const off = await client.execute(
        db,
        Batch.create('unsub-leg').unsubscribe('off', subId).build()
      );
      const echo = off.results.off && off.results.off.value;
      assert(echo, 'unsubscribe echo present');
      assertEq(echo.unsubscribeGrant, true);
      assertEq(echo.subId, subId, 'echo returns the ORIGINAL id');
      subId = undefined;
    } finally {
      // Best-effort cleanup so a failed assertion cannot leak a stream.
      if (subId !== undefined) {
        try {
          await client.execute(db, Batch.create('cleanup').unsubscribe('bye', subId).build());
        } catch (_) {}
      }
    }
  });

  test('DB error is a rejected ShamirDbError, never a decoded error Buffer', async () => {
    const err = await assertThrows(() =>
      client.execute('nonexistent_db_grant', {
        id: 'grant-err-leg',
        queries: { s: subscribe({ store: 'main', table: 'users' }) },
      })
    );
    assert(
      err instanceof ShamirDbError,
      `expected ShamirDbError, got ${err && err.constructor && err.constructor.name}`
    );
    assert(err.code === 'unknown_db', `expected code 'unknown_db', got code=${err.code}`);
  });
};
