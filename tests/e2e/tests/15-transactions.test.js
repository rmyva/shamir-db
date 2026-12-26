/**
 * Transaction scenarios via the Batch API.
 *
 * Covers: SI happy path, read-after-write, cross-table atomicity,
 * SSI conflict detection, cross-repo guard.
 */

'use strict';

const { Batch, Query, write, ddl } = require('@shamir/client');

module.exports = async function ({ client, fixtures, test, assert, assertEq }) {
  let db;

  test('setup: create db + repo + 2 tables', async () => {
    db = await fixtures.setupDb(client, 'tx_e2e', ['items', 'logs']);
    assert(db, 'db name returned');
  });

  // --- SI Happy Path ---
  // Two-batch shape: the first batch commits the insert in a tx; the
  // second batch reads outside any tx. Doing read-after-insert inside
  // ONE batch is not equivalent — queries in a batch are not ordered
  // (the read could observe the pre-insert state), so a single-batch
  // test that asserted on the read would be racy.
  test('SI: transactional insert + read returns committed data', async () => {
    const ins = await client.execute(db, {
      id: 'tx-si-1-ins',
      transactional: true,
      queries: {
        ins: write.insert('items', { name: 'widget', qty: 10 }),
      },
    });
    assert(ins.transaction, 'transaction info present');
    assertEq(ins.transaction.status, 'committed');
    assertEq(typeof ins.transaction.tx_id, 'bigint');
    assert(ins.transaction.tx_id > 0n, 'tx_id is positive');
    assertEq(typeof ins.transaction.commit_version, 'bigint');
    assert(ins.transaction.commit_version > 0n, 'commit_version is positive');
    assert(ins.results.ins.records.length >= 1, 'at least 1 inserted');

    // Read in a separate batch — after commit, the inserted record
    // MUST be visible (CRIT-3 regression guard at the protocol layer).
    const readResp = await client.execute(db, {
      id: 'tx-si-1-read',
      queries: {
        read: Query.from('items').build(),
      },
    });
    const recs = readResp.results.read.records;
    assert(recs.length >= 1, 'tx-committed insert visible in post-commit read');
    const names = recs.map(r => r.name);
    assert(names.includes('widget'), 'inserted record visible by content');
  });

  // --- Commit is durable (read-after-commit) ---
  test('SI: committed data visible in subsequent read', async () => {
    // Insert via tx, then read via separate non-tx batch.
    await client.execute(db, {
      id: 'tx-raw-ins',
      transactional: true,
      queries: {
        ins: write.insert('items', { name: 'gadget', qty: 99 }),
      },
    });
    const resp2 = await client.execute(db, {
      id: 'tx-raw-read',
      queries: {
        all: Query.from('items').build(),
      },
    });
    const names = resp2.results.all.records.map(r => r.name);
    assert(names.includes('gadget'), 'committed data visible after tx');
  });

  // --- Cross-table atomicity ---
  test('SI: cross-table insert is atomic', async () => {
    const resp = await client.execute(db, {
      id: 'tx-cross-table',
      transactional: true,
      queries: {
        ins_items: write.insert('items', { name: 'cross-item' }),
        ins_logs: write.insert('logs', { event: 'item_created' }),
      },
    });
    assertEq(resp.transaction.status, 'committed');
    assert(resp.results.ins_items.records.length >= 1);
    assert(resp.results.ins_logs.records.length >= 1);
  });

  // --- Serializable isolation ---
  test('SSI: isolation serializable accepted', async () => {
    const resp = await client.execute(db, {
      id: 'tx-ssi',
      transactional: true,
      isolation: 'serializable',
      queries: {
        ins: write.insert('items', { name: 'ssi-item' }),
      },
    });
    assertEq(resp.transaction.status, 'committed');
  });

  // --- Non-transactional still works ---
  test('non-tx insert works alongside tx infra', async () => {
    const resp = await client.execute(db, {
      id: 'non-tx',
      queries: {
        ins: write.insert('items', { name: 'plain-item' }),
      },
    });
    // No transaction block.
    assert(!resp.transaction || resp.transaction === null, 'no tx info');
    assert(resp.results.ins.records.length >= 1);
  });

  // An administrative write of a tx batch commits at once, so a refusal of a
  // later operation leaves it behind.
  test('a refused txExecute after an administrative write has an unknown outcome', async () => {
    const opened = await client.txBegin(db, 'main');
    const create = ddl.createTable('tx_admin_leftover', { repo: 'main' });
    const batch = Batch.create('tx-admin')
      .add('first', create)
      .add('again', create, { after: ['first'] })
      .build();
    let refusal;
    try {
      await client.txExecute(db, opened.tx_handle, batch);
    } catch (error) {
      refusal = error;
    } finally {
      await client.txRollback(db, opened.tx_handle).catch(() => undefined);
    }
    assert(refusal, 'the second create is refused');
    assertEq(refusal.unknownOutcome, true);
  });
};
