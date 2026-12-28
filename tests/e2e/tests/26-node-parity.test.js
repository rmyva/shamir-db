/**
 * The capabilities of the napi client beyond a batch, against a real server:
 * transactions, cursors, subscriptions, point reads, status, superuser calls,
 * login keys and the browser profile.
 */

'use strict';

const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');
const process = require('process');
const { Batch, Query, write, ddl, subscribe, filter, Ed25519Keypair } = require('@shamir/client');
const {
  ShamirClient,
  ShamirDbError,
  ShamirAbortError,
  ServerIdentityChangedError,
  ConnectionLostError,
  LoggedOutError,
  ReconnectRequiredError,
} = require('@shamir/client-node');
const { startMatrixServer } = require('../helpers/matrix-server');
const { setupDb } = require('../helpers/fixtures');

module.exports = async function ({ test, assert, assertEq, assertDeepEq, assertThrows }) {
  const TIMEOUTS = { connectTimeoutMs: 10000, handshakeTimeoutMs: 30000, requestTimeoutMs: 30000 };
  let fixturePromise = null;

  async function startFixture() {
    const m = await startMatrixServer();
    try {
      const admin = await ShamirClient.connect({
        host: m.host,
        port: m.ports.tcp,
        serverName: 'localhost',
        username: m.user,
        password: m.password,
        acceptNewHost: true,
        ...TIMEOUTS,
      });
      const db = await setupDb(admin, 'parity', ['items', 'logs', 'doomed']);
      return { m, admin, db };
    } catch (e) {
      await m.stop();
      throw e;
    }
  }

  function fixture() {
    if (fixturePromise === null) fixturePromise = startFixture();
    return fixturePromise;
  }

  function insert(admin, db, table, doc) {
    return admin.execute(db, Batch.create('ins').add('ins', write.insert(table, doc)).build());
  }

  function names(records) {
    return records.map((r) => r.name).sort();
  }

  /** The next push, bounded so that a lost one fails instead of hanging. */
  function nextPush(subscription) {
    let timer;
    const late = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error('no push within 20s')), 20000);
    });
    return Promise.race([subscription.next(), late]).finally(() => clearTimeout(timer));
  }

  test('interactive transaction: commit is visible, rollback leaves nothing', async () => {
    const { admin, db } = await fixture();
    const opened = await admin.txBegin(db, 'main', 'serializable');
    assertEq(opened.isolation, 'serializable');
    const staged = await admin.txExecute(
      db,
      opened.tx_handle,
      Batch.create('t').add('ins', write.insert('items', { name: 'in-tx' })).build()
    );
    assertEq(staged.results.ins.records.length, 1);
    const receipt = await admin.txCommit(db, opened.tx_handle, { mode: 'strict' });
    assertEq(receipt.status, 'committed');
    assertEq(typeof receipt.tx_id, 'bigint');
    assertEq(typeof opened.snapshot_version, 'bigint');
    assertEq(typeof receipt.commit_version, 'bigint');
    const seen = await admin.waitForVisibility(db, 'main', receipt.commit_version, { mode: 'strict' });
    assertEq(seen.state, 'visible');

    const second = await admin.txBegin(db, 'main');
    await admin.txExecute(
      db,
      second.tx_handle,
      Batch.create('t').add('ins', write.insert('items', { name: 'rolled-back' })).build()
    );
    await admin.txRollback(db, second.tx_handle);
    const read = await admin.execute(db, Batch.create('r').add('r', Query.from('items')).build());
    assertDeepEq(names(read.results.r.records), ['in-tx']);
  });

  test('cursors: page size, per-page override, cancel', async () => {
    const { admin, db } = await fixture();
    for (let i = 0; i < 5; i += 1) await insert(admin, db, 'logs', { name: `row-${i}` });

    const all = [];
    for await (const row of await admin.streamCursor(db, Query.from('logs'), 2)) all.push(row);
    assertDeepEq(names(all), ['row-0', 'row-1', 'row-2', 'row-3', 'row-4']);

    const first = await admin.createCursor(db, Query.from('logs'), 2);
    assertEq(first.page.records.length, 2);
    assertEq(first.has_more, true);
    const rest = await admin.fetchNext(first.cursor_id, 10);
    assertEq(rest.page.records.length, 3);
    assertEq(rest.has_more, false);

    const other = await admin.createCursor(db, Query.from('logs'), 1);
    assertEq(await admin.cancelCursorAdmin(db, other.cursor_id), 'cancelled');

    const open = await admin.createCursor(db, Query.from('logs'), 1);
    assertEq((await admin.cancelCursor(open.cursor_id)).kind, 'cursor_closed');
    await assertThrows(
      () => admin.fetchNext(open.cursor_id),
      (e) => e instanceof ShamirDbError && e.code === 'cursor_not_found'
    );
  });

  test('a subscription id outside u64 is refused by the native binding itself', async () => {
    const { admin } = await fixture();
    // `openSubscription` is inherited from the native class: no wrapper check runs.
    for (const bad of [-1n, 1n << 64n]) {
      await assertThrows(
        async () => admin.openSubscription(bad),
        (e) => /subId must be an unsigned 64-bit integer/.test(e.message)
      );
    }
  });

  test('subscription: named pushes, then unsubscribe', async () => {
    const { admin, db } = await fixture();
    const subscription = await admin.subscribe(db, subscribe({ store: 'main', table: 'items' }));
    try {
      await insert(admin, db, 'items', { name: 'pushed' });
      let push;
      do {
        push = (await nextPush(subscription)).value;
      } while (push.kind === 'ready');
      assertEq(push.kind, 'event');
      assertEq(push.missed, 0);
      assertEq(push.data.table, 'items');
      assertEq(push.data.value.name, 'pushed');
    } finally {
      await subscription.unsubscribe();
    }
    assertEq((await subscription.next()).done, true);
  });

  test('subscription: the delivered batch reads its event', async () => {
    const { admin } = await fixture();
    const db = await setupDb(admin, 'parity_event', ['src', 'audit']);
    const subscription = await admin.subscribe(db, subscribe({
      store: 'main',
      table: 'src',
      handle: (b) => b.add('log', write.insert('audit', [{
        t: filter.event('table'),
        o: filter.event('op'),
        k: filter.event('key'),
      }])),
    }));
    try {
      await insert(admin, db, 'src', { name: 'caused' });
      let push;
      do {
        push = (await nextPush(subscription)).value;
      } while (push.kind === 'ready');
      assertEq(push.kind, 'event');
      const read = await admin.execute(db, Batch.create('r').add('r', Query.from('audit')).build());
      const rows = read.results.r.records;
      assertEq(rows.length, 1);
      assertEq(rows[0].t, 'src');
      assertEq(rows[0].o, 'put');
      assert(/^[0-9a-f]+$/.test(rows[0].k), 'the key is hex');
    } finally {
      await subscription.unsubscribe();
    }
  });

  test('point read, operator status and DDL operation status', async () => {
    const { admin, db } = await fixture();
    const made = await insert(admin, db, 'items', { name: 'point' });
    const id = made.results.ins.records[0]._id;
    const row = await admin.getRecord(db, 'main', 'items', id);
    assertEq(row.name, 'point');
    assertEq(row._id, id);
    const found = await admin.execute(
      db,
      Batch.create('r').add('r', Query.from('items').where(filter.eq('name', 'point'))).build()
    );
    assertDeepEq(found.results.r.records[0], row);

    assert(typeof (await admin.operatorStatus()) === 'object', 'status record');
    assertEq(await admin.getDdlOpStatus(db, 'main', 'items', '8C2kCzsB2fJy9MiZos1mS'), null);
  });

  test('superuser calls, signing and cancellation', async () => {
    const { m, admin, db } = await fixture();
    const name = `parity-user-${process.pid}`;
    await admin.createScramUser(name, m.password, []);
    await admin.setSuperuser(name, true);
    await admin.setSuperuser(name, false);
    assert((await admin.kickSessions(name)) === 0, 'no session of the new user');

    const activity = await admin.listActivity(db, { scope: 'own', kind: 'sessions' });
    assert(Array.isArray(activity.rows), 'activity rows');
    assertEq(await admin.cancelTx(db, 999999), 'already_finished');
    assertEq(await admin.cancelRequest(db, 999999), 'already_finished');
    await admin.listShapeStats(db, { repo: 'main', limit: 10 });
    await admin.resetShapeStats(db, { repo: 'main' });
    assertEq((await admin.listJournalHolds(db, { repo: 'main' })).length, 0);
    assert(admin.serverQueryVersion() > 0, 'advertised query version');
    assertEq(admin.kdfUpgradeRequired(), false);
    assertEq(admin.rotationInProgress(), null);

    // The builders take the client as their signer.
    await admin.execute(db, Batch.create('d').add('d', ddl.dropTable(admin, db, 'main', 'doomed')).build());
  });

  test('a serializable conflict rejects the later commit', async () => {
    const { m, admin, db } = await fixture();
    const second = await ShamirClient.connectPlain({
      host: m.host,
      port: m.ports.plain,
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...TIMEOUTS,
    });
    try {
      await insert(admin, db, 'items', { name: 'contended' });
      const read = Batch.create('r').add('r', Query.from('items')).build();
      const stage = (name) =>
        Batch.create('w').add('w', write.insert('items', { name })).build();
      const one = await admin.txBegin(db, 'main', 'serializable');
      const two = await second.txBegin(db, 'main', 'serializable');
      await admin.txExecute(db, one.tx_handle, read);
      await second.txExecute(db, two.tx_handle, read);
      await admin.txExecute(db, one.tx_handle, stage('first'));
      await second.txExecute(db, two.tx_handle, stage('second'));
      assertEq((await admin.txCommit(db, one.tx_handle)).status, 'committed');
      await assertThrows(
        () => second.txCommit(db, two.tx_handle),
        (e) => e instanceof ShamirDbError && e.code === 'tx_conflict' &&
          e.transaction.status === 'aborted'
      );
    } finally {
      await second.close();
    }
  });

  test('a wrong pin is a changed server identity', async () => {
    const { m } = await fixture();
    await assertThrows(
      () => ShamirClient.connect({
        host: m.host,
        port: m.ports.tcp,
        serverName: 'localhost',
        username: m.user,
        password: m.password,
        trustedPin: Buffer.alloc(32, 0xa5),
        ...TIMEOUTS,
      }),
      (e) => e instanceof ServerIdentityChangedError && e.rotation === undefined &&
        e.presentedPin.length === 32
    );
  });

  test('journal holds: an unknown id is not found', async () => {
    const { admin, db } = await fixture();
    await assertThrows(
      () => admin.cancelJournalHold(db, { repo: 'main', id: 'unknown' }),
      (e) => e instanceof ShamirDbError && e.code === 'not_found'
    );
  });

  test('REST: ping and a named batch on the certificate the connection names', async () => {
    const { m, admin, db } = await fixture();
    await insert(admin, db, 'items', { name: 'over-rest' });
    const rest = await admin.openRestSession(`${m.host}:${m.ports.rest}`);
    await rest.ping();
    const reply = await rest.execute(
      db,
      Batch.create('r')
        .add('r', Query.from('items').where(filter.eq('name', 'over-rest')))
        .build()
    );
    assertDeepEq(names(reply.results.r.records), ['over-rest']);
  });

  test('db(name): query, tx with rollback on a throw, and runLive', async () => {
    const { admin, db } = await fixture();
    const facade = admin.db(db);
    const done = await facade.tx(async (tx) => {
      await tx.run(write.insert('logs', { name: 'facade-tx' }));
      return 'staged';
    });
    assertEq(done.status, 'committed');
    assertEq(done.value, 'staged');
    await assertThrows(
      () => facade.tx(async (tx) => {
        await tx.run(write.insert('logs', { name: 'facade-undone' }));
        throw new Error('undo');
      }),
      (e) => e.message === 'undo'
    );
    const rows = await facade.query('logs')
      .where(filter.in_('name', ['facade-tx', 'facade-undone']))
      .rows();
    assertDeepEq(names(rows), ['facade-tx']);

    const { subs } = await facade.runLive(
      facade.batch('live').add('sub', subscribe({ table: 'logs' }))
    );
    await insert(admin, db, 'logs', { name: 'facade-push' });
    for (;;) {
      const { value, done: ended } = await nextPush(subs.sub);
      assert(!ended, 'the subscription stays open');
      if (value.kind !== 'event') continue;
      assertEq((await subs.sub.nameData(value)).value.name, 'facade-push');
      break;
    }
    await subs.sub.unsubscribe();
  });

  test('a signal ends a call; an aborted one is never sent', async () => {
    const { admin, db } = await fixture();
    const controller = new AbortController();
    controller.abort();
    await assertThrows(
      () => admin.execute(
        db,
        Batch.create('w').add('w', write.insert('logs', { name: 'aborted' })).build(),
        undefined,
        { signal: controller.signal }
      ),
      (e) => e instanceof ShamirAbortError && e.unknownOutcome === false
    );
    const rows = await admin.db(db).query('logs').where(filter.eq('name', 'aborted')).rows();
    assertEq(rows.length, 0);
  });

  test('REST: request takes a stateless DbRequest, and a refusal names its action', async () => {
    const { m, admin, db } = await fixture();
    const rest = await admin.openRestSession(`${m.host}:${m.ports.rest}`);
    const reply = await rest.request({
      op: 'execute',
      query_version: 5,
      db,
      batch: Batch.create('r').add('r', Query.from('items')).build(),
    });
    assertEq(reply.kind, 'batch');
    await assertThrows(
      () => admin.cancelJournalHold(db, { repo: 'main', id: 'unknown' }),
      (e) => e.clientAction === 'refresh_handle'
    );
    const { receipts } = await admin.executeWithReceipts(
      db,
      Batch.create('w').add('w', write.insert('logs', { name: 'receipt' })).build()
    );
    assertEq(receipts.length, 1);
    assertEq(receipts[0].repo, 'main');
  });

  test('login keys: enroll, list, browser-profile key login and reconnect, revoke', async () => {
    const { m, admin } = await fixture();
    const seed = crypto.randomBytes(32);
    const key = Ed25519Keypair.fromSeed(seed);
    const publicKey = Buffer.from(key.publicKey);
    const challenge = await admin.beginAuthKeyEnrollment(publicKey, 'napi parity');
    const transcript = admin.authKeyEnrollmentTranscript(publicKey, challenge);
    const added = await admin.addAuthKey(challenge.challenge_id, publicKey, key.sign(transcript));
    const listed = await admin.listAuthKeys();
    assert(listed.keys.some((k) => k.kid === added.kid), 'the new key is listed');

    const browser = {
      host: m.host,
      port: m.ports.browser,
      serverName: 'localhost',
      caPem: m.caPem,
      ...TIMEOUTS,
    };
    const byKey = await ShamirClient.connectKeyWsBrowser({
      ...browser,
      origin: m.browserOrigin,
      username: m.user,
      kid: added.kid,
      privateKey: seed,
      trustedPin: admin.serverPubKeyPin(),
    });
    try {
      await byKey.ping();
      const resumed = await byKey.reconnectWsBrowser(browser);
      try {
        await resumed.ping();
      } finally {
        await resumed.close();
      }
    } finally {
      await byKey.close();
    }
    assertEq(await admin.revokeAuthKey(added.kid), added.kid);
  });

  test('the change journal, a principal id and the dictionaries', async () => {
    const { m, admin, db } = await fixture();
    await insert(admin, db, 'items', { name: 'journalled' });
    const changes = await admin.changesSince(db, 'main', 0n, 10, true);
    assertEq(changes.changes_since, 0n);
    assert(Array.isArray(changes.events), 'journal events');

    const user = `parity-principal-${process.pid}`;
    await admin.createScramUser(user, m.password, []);
    assertEq(typeof (await admin.resolvePrincipal(user)), 'bigint');
    await assertThrows(
      () => admin.resolvePrincipal('nobody-here'),
      (e) => /no such user/.test(e.message)
    );
    assert(admin.dictionaries.fieldMap(db, 'main').getId('name') !== undefined, 'a field id');
  });

  test('signOp replaces a stale tag', async () => {
    const { admin, db } = await fixture();
    await admin.execute(db, Batch.create('t').add('t', ddl.createTable('signed', { repo: 'main' })).build());
    const stale = ddl.dropTable({ hmacTagHex: () => '00' }, db, 'main', 'signed');
    await assertThrows(
      () => admin.execute(db, Batch.create('d').add('d', stale).build()),
      (e) => e instanceof ShamirDbError && e.code === 'hmac_mismatch'
    );
    await admin.execute(db, Batch.create('d').add('d', admin.signOp(db, stale)).build());
  });

  test('online backup runs to its end; an export needs a configured root', async () => {
    const { admin, db } = await fixture();
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-node-backup-'));
    try {
      const started = await admin.startBackup(db, root);
      let status = await admin.backupStatus(db);
      for (let i = 0; status.running && i < 600; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 100));
        status = await admin.backupStatus(db);
      }
      assertEq(status.running, false);
      assertEq(status.backup_id, started.backup_id);
      assertEq(status.last_error ?? null, null);
      assertEq((await admin.cancelBackup(db)).cancelled, false);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
    for (const call of [
      () => admin.startExport(db),
      () => admin.exportStatus(db),
      () => admin.cancelExport(db),
    ]) {
      await assertThrows(call, (e) => e instanceof ShamirDbError && e.code === 'unsupported_operation');
    }
  });

  test('session generation, the REST facts and the errors of an ended client', async () => {
    const { m, admin } = await fixture();
    const login = { host: m.host, port: m.ports.plain, username: m.user, password: m.password };
    const first = await ShamirClient.connectPlain({ ...login, acceptNewHost: true, ...TIMEOUTS });
    const next = await first.reconnectPlain({ host: m.host, port: m.ports.plain, ...TIMEOUTS });
    assert(next.generation() > first.generation(), 'a later generation');
    await first.close();
    await assertThrows(
      () => first.ping(),
      (e) => e instanceof ConnectionLostError && e.unknownOutcome === false
    );
    await next.logout();
    await assertThrows(() => next.ping(), (e) => e instanceof LoggedOutError);

    const authority = `${m.host}:${m.ports.rest}`;
    const rest = await admin.openRestSession(authority, { requestTimeoutMs: 10000 });
    assertEq(rest.authority, authority);
    assert(rest.expiresAtNs > 0n, 'a REST expiry');
    await rest.ping();
  });

  test('own signer on every transport; an exported state resumes once', async () => {
    const { m, admin } = await fixture();
    const key = Ed25519Keypair.fromSeed(crypto.randomBytes(32));
    const publicKey = Buffer.from(key.publicKey);
    const challenge = await admin.beginAuthKeyEnrollment(publicKey, 'own signer');
    const transcript = admin.authKeyEnrollmentTranscript(publicKey, challenge);
    const { kid } = await admin.addAuthKey(challenge.challenge_id, publicKey, key.sign(transcript));
    const login = {
      username: m.user,
      kid,
      publicKey,
      sign: async (message) => key.sign(message),
      trustedPin: admin.serverPubKeyPin(),
    };

    const tcp = { host: m.host, port: m.ports.tcp, serverName: 'localhost', ...TIMEOUTS };
    const ws = { ...tcp, port: m.ports.ws };
    const plain = { host: m.host, port: m.ports.plain, ...TIMEOUTS };
    const ipc = { addr: m.ipcAddr, ...TIMEOUTS };
    const browser = { ...tcp, port: m.ports.browser, caPem: m.caPem };
    const quic = { ...tcp, port: m.ports.quic };
    const transports = [
      ['connectKey', tcp, 'reconnect', tcp],
      ['connectKeyWs', ws, 'reconnectWs', ws],
      ['connectKeyQuic', quic, 'reconnectQuic', quic],
      ['connectKeyPlain', plain, 'reconnectPlain', plain],
      ['connectKeyLocal', ipc, 'reconnectLocal', ipc],
      ['connectKeyWsBrowser', { ...browser, origin: m.browserOrigin }, 'reconnectWsBrowser', browser],
    ];
    for (const [connect, to, reconnect, again] of transports) {
      const client = await ShamirClient[connect]({ ...to, ...login });
      const state = client.reconnectState();
      await client.disconnect();
      const next = await state[reconnect](again);
      await next.ping();
      await assertThrows(() => state[reconnect](again), (e) => e instanceof Error);
      const current = next.reconnectState();
      await next.logout();
      await assertThrows(() => current[reconnect](again), (e) => e instanceof ReconnectRequiredError);
    }

    const failure = new Error('the key service is down');
    await assertThrows(
      () => ShamirClient.connectKey({ ...tcp, ...login, sign: () => Promise.reject(failure) }),
      (e) => e.cause === failure
    );
    await assertThrows(
      () => ShamirClient.connectKey({ ...tcp, ...login, sign: async () => Buffer.alloc(64, 7) }),
      (e) => /does not verify/.test(e.message)
    );
    // Held until the end: a collected promise fails the login before its timeout.
    const unanswered = [];
    await assertThrows(
      () => ShamirClient.connectKey({
        ...tcp,
        ...login,
        handshakeTimeoutMs: 2000,
        sign: () => new Promise((resolve) => unanswered.push(resolve)),
      }),
      (e) => e.name === 'ConnectTimeoutError'
    );
    assertEq(unanswered.length, 1);
    assertEq(await admin.revokeAuthKey(kid), kid);
  });

  test('node parity server teardown', async () => {
    if (fixturePromise === null) return;
    let started = null;
    try {
      started = await fixturePromise;
    } catch (_) {
      return; // start failed and already stopped its server
    }
    await started.admin.close();
    await started.m.stop();
  });
};
