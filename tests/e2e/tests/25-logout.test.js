/**
 * Logout and kick through the napi client against a real server.
 */

'use strict';

const process = require('process');
const { ShamirClient, ShamirDbError } = require('@shamir/client-node');
const { startMatrixServer } = require('../helpers/matrix-server');

module.exports = async function ({ test, assert, assertEq, assertThrows }) {
  const PASSWORD = 'correct horse battery staple';
  let matrixPromise = null;
  let adminPromise = null;
  let counter = 0;

  function matrix() {
    if (matrixPromise === null) matrixPromise = startMatrixServer();
    return matrixPromise;
  }

  function connect(m, username, password) {
    return ShamirClient.connect({
      host: m.host,
      port: m.ports.tcp,
      serverName: 'localhost',
      username,
      password,
      acceptNewHost: true,
      connectTimeoutMs: 10000,
      handshakeTimeoutMs: 30000,
      requestTimeoutMs: 30000,
    });
  }

  function admin(m) {
    if (adminPromise === null) adminPromise = connect(m, m.user, m.password);
    return adminPromise;
  }

  // A fresh account with two sessions.
  async function twoSessions(m) {
    counter += 1;
    const name = `out-user-${process.pid}-${counter}`;
    await (await admin(m)).createScramUser(name, PASSWORD, []);
    return { name, first: await connect(m, name, PASSWORD), second: await connect(m, name, PASSWORD) };
  }

  async function closeQuietly(c) {
    try {
      await c.close();
    } catch (_) {
      /* best-effort cleanup */
    }
  }

  test('logout ends this session only, kickSessions the rest', async () => {
    const m = await matrix();
    const { name, first, second } = await twoSessions(m);
    try {
      assertEq(await first.logout(), 1);
      await assertThrows(() => first.ping(), undefined, 'the client is closed');
      await second.ping();
      // The first family is gone, not only its socket: one is left to end.
      assertEq(await (await admin(m)).kickSessions(name), 1);
      await assertThrows(() => second.ping(), undefined, 'the kicked session is over');
    } finally {
      await closeQuietly(second);
    }
  });

  test('logout with otherSessions ends every session of the user', async () => {
    const m = await matrix();
    const { name, first, second } = await twoSessions(m);
    try {
      assertEq(await first.logout({ otherSessions: true }), 2);
      await assertThrows(() => second.ping(), undefined, 'the other session is over');
      assertEq(await (await admin(m)).kickSessions(name), 0);
    } finally {
      await closeQuietly(second);
    }
  });

  test('kickSessions is refused to a non-superuser', async () => {
    const m = await matrix();
    const { name, first, second } = await twoSessions(m);
    try {
      await assertThrows(
        () => first.kickSessions(name),
        (e) => e instanceof ShamirDbError && e.code === 'permission_denied'
      );
      await second.ping();
      assert((await first.logout({ otherSessions: true })) === 2, 'both sessions end');
    } finally {
      await closeQuietly(second);
    }
  });

  test('logout server teardown', async () => {
    if (matrixPromise === null) return;
    let m = null;
    try {
      m = await matrixPromise;
    } catch (_) {
      return; // start failed and already stopped its server
    }
    if (adminPromise !== null) await closeQuietly(await adminPromise.catch(() => null));
    await m.stop();
  });
};
