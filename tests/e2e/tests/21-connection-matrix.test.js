/**
 * Connection matrix — every napi connection variant against ONE server that
 * exposes TCP+TLS, WS+TLS, the browser-profile WS+TLS listener, QUIC, plain
 * loopback TCP and a local IPC listener — six listeners in all
 * (see helpers/matrix-server.js).
 *
 * The matrix server is started lazily by the first test and stopped by the
 * last one; the shared `server`/`client` of the orchestrator are not used.
 */

'use strict';

const dgram = require('dgram');
const process = require('process');
const { Query, filter, write } = require('@shamir/client');
const shamirClient = require('@shamir/client-node');
const { ShamirClient, ConnectTimeoutError, ServerIdentityChangedError, ConnectionClosedError } = shamirClient;
const { startMatrixServer } = require('../helpers/matrix-server');

module.exports = async function ({ test, assert, assertEq, assertThrows, fixtures }) {
  // Bounded deadlines so a hung connect fails the test instead of the run.
  const SESSION_TIMEOUTS = { connectTimeoutMs: 10000, handshakeTimeoutMs: 30000, requestTimeoutMs: 30000 };
  const LOCAL_TIMEOUTS = { connectTimeoutMs: 10000, requestTimeoutMs: 30000 };

  let matrixPromise = null;
  let counter = 0;
  // The server admits at most 16 live sessions per user (MAX_SESSIONS_PER_USER), so
  // the suite shares ONE admin session and uses a fresh ordinary user for every
  // session-and-reconnect case.
  let sharedAdminPromise = null;

  function matrix() {
    if (matrixPromise === null) matrixPromise = startMatrixServer();
    return matrixPromise;
  }

  function unique(prefix) {
    counter += 1;
    return `${prefix}-${process.pid}-${counter}`;
  }

  async function closeQuietly(c) {
    if (c) {
      try {
        await c.close();
      } catch (_) {
        /* best-effort cleanup */
      }
    }
  }

  async function adminTcp(m) {
    return ShamirClient.connect({
      host: m.host,
      port: m.ports.tcp,
      serverName: 'localhost',
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
  }

  function sharedAdmin(m) {
    if (sharedAdminPromise === null) sharedAdminPromise = adminTcp(m);
    return sharedAdminPromise;
  }

  // A fresh table with one seeded row, built with the shared fixtures.
  async function freshDb(admin, label) {
    const db = await fixtures.setupDb(admin, label, ['t']);
    await fixtures.seed(admin, db, 't', [{ id: 'a', qty: 1 }]);
    return db;
  }

  async function readRows(c, db, id) {
    const resp = await c.execute(db, {
      id: 'r',
      queries: { r: Query.from('t').where(filter.eq('id', id)).build() },
    });
    return resp.results.r.records;
  }

  async function writeRow(c, db, id, qty) {
    await c.execute(db, {
      id: 'w',
      queries: { w: write.upsert('t', { id }, { id, qty }) },
    });
  }

  function browserSessionOpts(m, user) {
    return {
      host: m.host,
      port: m.ports.browser,
      serverName: 'localhost',
      origin: m.browserOrigin,
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      caPem: m.caPem,
      ...SESSION_TIMEOUTS,
    };
  }

  // A refusal must come from the server or the transport, not from wrapper
  // validation (TypeError) and not from a timeout.
  function isServerRefusal(e) {
    return !(e instanceof TypeError) && !/timed? ?out|timeout/i.test(String(e && e.message));
  }

  // Reconnect `first`, prove the successor serves requests under the same
  // session identity, and that the predecessor no longer does.
  async function assertReconnects(first, reconnect) {
    let next = null;
    try {
      const sid = Buffer.from(first.sessionId());
      const pin = Buffer.from(first.serverPubKeyPin());
      next = await reconnect(first);
      await next.ping();
      assert(Buffer.from(next.sessionId()).equals(sid), 'the session identity must survive');
      assert(Buffer.from(next.serverPubKeyPin()).equals(pin), 'the server pin must survive');
      await assertThrows(() => first.ping(), isServerRefusal, 'the predecessor must be retired');
      // Closing the retired connection must not end the session that moved on.
      await closeQuietly(first);
      await next.ping();
    } finally {
      await closeQuietly(next);
      await closeQuietly(first);
    }
  }

  async function ordinaryUser(admin) {
    const name = unique('matrix-user');
    const password = `pw-${unique('secret')}-Zx9`;
    await admin.createScramUser(name, password, []);
    return { name, password };
  }

  // A fresh ordinary user with its own SCRAM session over TCP+TLS.
  async function freshUserTcp(m) {
    const user = await ordinaryUser(await sharedAdmin(m));
    return ShamirClient.connect({
      host: m.host,
      port: m.ports.tcp,
      serverName: 'localhost',
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
  }

  // Same over plain loopback TCP.
  async function freshUserPlain(m) {
    const user = await ordinaryUser(await sharedAdmin(m));
    return ShamirClient.connectPlain({
      host: m.host,
      port: m.ports.plain,
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
  }

  function quicSessionOpts(m, user) {
    return {
      host: m.host,
      port: m.ports.quic,
      serverName: 'localhost',
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    };
  }

  test('matrix server starts with six listeners', async () => {
    const m = await matrix();
    assert(m.caPem.includes('BEGIN CERTIFICATE'), 'caPem must be a PEM certificate');
    assert(m.ipcAddr.length > 0, 'ipc address must be set');
    assertEq(m.browserOrigin, 'https://shamir.test');
    assertEq(Object.keys(m.ports).sort().join(','), 'browser,plain,quic,rest,tcp,ws');
  });

  // ─── connectWs ─────────────────────────────────────────────────────────

  test('connectWs: scram session, ping and execute round trip', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectWs({
      host: m.host,
      port: m.ports.ws,
      serverName: 'localhost',
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
    try {
      assertEq(c.sessionId().length, 32);
      const pin = c.serverPubKeyPin();
      assertEq(pin.length, 32);
      assert(pin.some((b) => b !== 0), 'SCRAM session carries a real server pin');
      await c.ping();
      const db = await freshDb(c, 'mx_ws');
      const rows = await readRows(c, db, 'a');
      assertEq(rows.length, 1);
    } finally {
      await closeQuietly(c);
    }
  });

  // ─── connectQuic ───────────────────────────────────────────────────────

  test('connectQuic: scram session, ping and execute round trip', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectQuic(quicSessionOpts(m, { name: m.user, password: m.password }));
    try {
      assertEq(c.sessionId().length, 32);
      const pin = c.serverPubKeyPin();
      assertEq(pin.length, 32);
      assert(pin.some((b) => b !== 0), 'SCRAM session carries a real server pin');
      await c.ping();
      const db = await freshDb(c, 'mx_quic');
      await writeRow(c, db, 'b', 7);
      assertEq((await readRows(c, db, 'b')).length, 1);
    } finally {
      await closeQuietly(c);
    }
  });

  test('connectQuic: trustedPin refuses a wrong pin and accepts the right one', async () => {
    const m = await matrix();
    const user = await ordinaryUser(await sharedAdmin(m));
    const pin = Buffer.from((await sharedAdmin(m)).serverPubKeyPin());
    const wrong = Buffer.from(pin);
    wrong[0] ^= 1;
    const opts = { ...quicSessionOpts(m, user), acceptNewHost: false };
    await assertThrows(
      () => ShamirClient.connectQuic({ ...opts, trustedPin: wrong }),
      (e) => e instanceof ServerIdentityChangedError && e.presentedPin.equals(pin),
      'a wrong trustedPin must be refused with the presented pin reported'
    );
    let c;
    try {
      c = await ShamirClient.connectQuic({ ...opts, trustedPin: pin });
      await c.ping();
    } finally {
      if (c !== undefined) await c.close();
    }
    await assertThrows(
      () =>
        c.reconnectQuic({ host: m.host, port: m.ports.quic, serverName: 'localhost', ...SESSION_TIMEOUTS }),
      (e) => e instanceof ConnectionClosedError && e.code === 'connection_closed' && e.unknownOutcome === false && e.retryable === false,
      'a closed client has no QUIC session to continue'
    );
  });

  test('connectQuic: a silent UDP port ends in a connect timeout', async () => {
    // Takes the datagrams and never answers, as a blocked path does.
    const silent = dgram.createSocket('udp4');
    await new Promise((resolve) => silent.bind(0, '127.0.0.1', resolve));
    try {
      await assertThrows(
        () =>
          ShamirClient.connectQuic({
            host: '127.0.0.1',
            port: silent.address().port,
            serverName: 'localhost',
            username: 'u',
            password: 'p',
            acceptNewHost: true,
            connectTimeoutMs: 1000,
          }),
        (e) => e instanceof ConnectTimeoutError && /UDP/.test(e.message),
        'the timeout must name the UDP path'
      );
    } finally {
      silent.close();
    }
  });

  // ─── connectPlain ──────────────────────────────────────────────────────

  test('connectPlain: loopback plain TCP ping', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectPlain({
      host: m.host,
      port: m.ports.plain,
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...SESSION_TIMEOUTS,
    });
    try {
      assertEq(c.sessionId().length, 32);
      const pin = c.serverPubKeyPin();
      assertEq(pin.length, 32);
      assert(pin.some((b) => b !== 0), 'SCRAM session carries a real server pin');
      await c.ping();
    } finally {
      await closeQuietly(c);
    }
  });

  test('connectPlain: non-loopback host is refused before any socket', async () => {
    const m = await matrix();
    await assertThrows(
      () =>
        ShamirClient.connectPlain({
          host: '192.0.2.1',
          port: m.ports.plain,
          username: m.user,
          password: m.password,
          acceptNewHost: true,
          ...SESSION_TIMEOUTS,
        }),
      (e) => /loopback/i.test(e.message),
      'non-loopback plain connect must name the loopback rule'
    );
  });

  // ─── connectLocal ──────────────────────────────────────────────────────

  test('connectLocal: IPC listener ping', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectLocal({
      addr: m.ipcAddr,
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...LOCAL_TIMEOUTS,
    });
    try {
      await c.ping();
    } finally {
      await closeQuietly(c);
    }
  });

  // ─── reconnect ─────────────────────────────────────────────────────────

  test('reconnect: TCP+TLS session continues over TCP+TLS', async () => {
    const m = await matrix();
    await assertReconnects(await freshUserTcp(m), (c) =>
      c.reconnect({ host: m.host, port: m.ports.tcp, serverName: 'localhost', ...SESSION_TIMEOUTS }));
  });

  test('reconnectWs: TCP+TLS session continues over WS+TLS', async () => {
    const m = await matrix();
    await assertReconnects(await freshUserTcp(m), (c) =>
      c.reconnectWs({ host: m.host, port: m.ports.ws, serverName: 'localhost', ...SESSION_TIMEOUTS }));
  });

  test('reconnectQuic: a QUIC session continues over QUIC', async () => {
    const m = await matrix();
    const user = await ordinaryUser(await sharedAdmin(m));
    const first = await ShamirClient.connectQuic(quicSessionOpts(m, user));
    await assertReconnects(first, (c) =>
      c.reconnectQuic({ host: m.host, port: m.ports.quic, serverName: 'localhost', ...SESSION_TIMEOUTS }));
  });

  test('reconnectQuic: TCP+TLS session continues over QUIC', async () => {
    const m = await matrix();
    await assertReconnects(await freshUserTcp(m), (c) =>
      c.reconnectQuic({ host: m.host, port: m.ports.quic, serverName: 'localhost', ...SESSION_TIMEOUTS }));
  });

  test('reconnectPlain: plain session continues over plain TCP', async () => {
    const m = await matrix();
    await assertReconnects(await freshUserPlain(m), (c) =>
      c.reconnectPlain({ host: m.host, port: m.ports.plain, ...SESSION_TIMEOUTS }));
  });

  test('reconnectLocal: IPC session continues over IPC', async () => {
    const m = await matrix();
    const user = await ordinaryUser(await sharedAdmin(m));
    const first = await ShamirClient.connectLocal({
      addr: m.ipcAddr,
      username: user.name,
      password: user.password,
      acceptNewHost: true,
      ...LOCAL_TIMEOUTS,
    });
    await assertReconnects(first, (c) =>
      c.reconnectLocal({ addr: m.ipcAddr, handshakeTimeoutMs: 30000, ...LOCAL_TIMEOUTS }));
  });

  test('reconnect: a different channel binding is refused both ways', async () => {
    const m = await matrix();
    const tls = await freshUserTcp(m);
    const plain = await freshUserPlain(m);
    try {
      await assertThrows(
        () => tls.reconnectPlain({ host: m.host, port: m.ports.plain, ...SESSION_TIMEOUTS }),
        isServerRefusal,
        'a TLS session must not continue over plain TCP');
      await assertThrows(
        () => plain.reconnect({ host: m.host, port: m.ports.tcp, serverName: 'localhost', ...SESSION_TIMEOUTS }),
        isServerRefusal,
        'a plain session must not continue over TLS');
      // The refused attempts leave the original sessions usable.
      await tls.ping();
      await plain.ping();
    } finally {
      await closeQuietly(tls);
      await closeQuietly(plain);
    }
  });

  test('reconnect: a closed client cannot be continued', async () => {
    const m = await matrix();
    const first = await freshUserTcp(m);
    await first.close();
    await assertThrows(
      () => first.reconnect({ host: m.host, port: m.ports.tcp, serverName: 'localhost', ...SESSION_TIMEOUTS }),
      (e) => e instanceof ConnectionClosedError && e.code === 'connection_closed' && e.unknownOutcome === false && e.retryable === false,
      'a closed client has no session to continue');
  });

  // ─── browser-profile WebSocket ───────────────────────────────────────

  test('connectWsBrowser: session over the browser profile runs a batch', async () => {
    const m = await matrix();
    const c = await ShamirClient.connectWsBrowser(browserSessionOpts(m, { name: m.user, password: m.password }));
    try {
      assertEq(c.sessionId().length, 32);
      const pin = c.serverPubKeyPin();
      assertEq(pin.length, 32);
      assert(pin.some((b) => b !== 0), 'SCRAM session carries a real server pin');
      await c.ping();
      const db = await freshDb(c, 'mx_browser');
      await writeRow(c, db, 'b', 7);
      assertEq((await readRows(c, db, 'b')).length, 1);
    } finally {
      await closeQuietly(c);
    }
  });

  test('connectWsBrowser: missing Origin is refused before the native call', async () => {
    const m = await matrix();
    await assertThrows(
      () =>
        ShamirClient.connectWsBrowser({
          host: m.host,
          port: m.ports.browser,
          serverName: 'localhost',
          username: m.user,
          password: m.password,
          acceptNewHost: true,
          caPem: m.caPem,
          ...SESSION_TIMEOUTS,
        }),
      (e) => e instanceof TypeError && /origin/.test(e.message),
      'missing Origin must be refused by the JS wrapper'
    );
  });

  test('connectWsBrowser: empty Origin is refused by the listener (400)', async () => {
    const m = await matrix();
    await assertThrows(
      () =>
        ShamirClient.connectWsBrowser({
          host: m.host,
          port: m.ports.browser,
          serverName: 'localhost',
          origin: '',
          username: m.user,
          password: m.password,
          acceptNewHost: true,
          caPem: m.caPem,
          ...SESSION_TIMEOUTS,
        }),
      (e) => /400/.test(e.message),
      'empty Origin must be refused by the listener'
    );
  });

  test('connectWsBrowser: wrong Origin is refused by the listener (403)', async () => {
    const m = await matrix();
    await assertThrows(
      () =>
        ShamirClient.connectWsBrowser({
          host: m.host,
          port: m.ports.browser,
          serverName: 'localhost',
          origin: 'https://evil.example',
          username: m.user,
          password: m.password,
          acceptNewHost: true,
          caPem: m.caPem,
          ...SESSION_TIMEOUTS,
        }),
      (e) => /403/.test(e.message),
      'wrong Origin must be refused by the listener'
    );
  });

  // ─── retired token and ticket surface ──────────────────────────────────

  test('retired token and ticket APIs are not exported', () => {
    assertEq(ShamirClient.resume, undefined);
    assertEq(ShamirClient.prototype.resumptionTicket, undefined);
    assertEq(shamirClient.ShamirTokenHttpClient, undefined);
    assertEq(shamirClient.login, undefined);
    assertEq(ShamirClient.connectTokenWs, undefined);
    assertEq(ShamirClient.prototype.createApiToken, undefined);
  });

  test('matrix server teardown', async () => {
    if (sharedAdminPromise !== null) {
      try {
        await closeQuietly(await sharedAdminPromise);
      } catch (_) {
        /* admin connect failed; nothing to close */
      }
    }
    if (matrixPromise === null) return;
    let m = null;
    try {
      m = await matrixPromise;
    } catch (_) {
      return; // start failed; startMatrixServer already cleaned up
    }
    await m.stop();
  });
};
