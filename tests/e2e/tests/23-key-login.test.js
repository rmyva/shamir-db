/**
 * Key login against a real server: enroll an Ed25519 key, then log in with it
 * through every native variant and send a request.
 *
 * The napi binding has no enrollment call, so the key is enrolled through the
 * TypeScript client over local IPC.
 */

'use strict';

const crypto = require('crypto');
const { connectLocal, Ed25519Keypair } = require('@shamir/client');
const { ShamirClient } = require('@shamir/client-node');
const { startMatrixServer } = require('../helpers/matrix-server');

module.exports = async function ({ test, assertEq }) {
  const TIMEOUTS = { connectTimeoutMs: 10000, handshakeTimeoutMs: 30000, requestTimeoutMs: 30000 };

  let fixturePromise = null;

  async function enroll(m) {
    const seed = crypto.randomBytes(32);
    const key = Ed25519Keypair.fromSeed(seed);
    const admin = await connectLocal({
      addr: m.ipcAddr,
      username: m.user,
      password: m.password,
      acceptNewHost: true,
    });
    try {
      const challenge = await admin.beginAuthKeyEnrollment(key.publicKey, 'napi e2e');
      const transcript = admin.authKeyEnrollmentTranscript(key.publicKey, challenge);
      const added = await admin.addAuthKey(challenge.challenge_id, key.publicKey, key.sign(transcript));
      const login = {
        username: m.user,
        kid: added.key.kid,
        privateKey: seed,
        trustedPin: Buffer.from(admin.trustedPin()),
        ...TIMEOUTS,
      };
      return login;
    } finally {
      await admin.close();
    }
  }

  // One server and one enrolled key, shared by the logins below.
  async function startFixture() {
    const m = await startMatrixServer();
    try {
      return { m, login: await enroll(m) };
    } catch (e) {
      await m.stop();
      throw e;
    }
  }

  function fixture() {
    if (fixturePromise === null) fixturePromise = startFixture();
    return fixturePromise;
  }

  async function requestAndClose(c) {
    try {
      assertEq(c.sessionId().length, 32);
      await c.ping();
    } finally {
      await c.close();
    }
  }

  test('connectKey: key login over TCP+TLS serves a request', async () => {
    const { m, login } = await fixture();
    await requestAndClose(
      await ShamirClient.connectKey({ ...login, host: m.host, port: m.ports.tcp, serverName: 'localhost' })
    );
  });

  test('connectKeyWs: key login over WebSocket, signed for localhost', async () => {
    const { m, login } = await fixture();
    await requestAndClose(
      await ShamirClient.connectKeyWs({
        ...login,
        host: m.host,
        port: m.ports.ws,
        serverName: 'localhost',
        authority: `localhost:${m.ports.ws}`,
      })
    );
  });

  test('connectKeyQuic: key login over QUIC serves a request', async () => {
    const { m, login } = await fixture();
    await requestAndClose(
      await ShamirClient.connectKeyQuic({ ...login, host: m.host, port: m.ports.quic, serverName: 'localhost' })
    );
  });

  test('connectKeyPlain: key login over plain TCP serves a request', async () => {
    const { m, login } = await fixture();
    await requestAndClose(await ShamirClient.connectKeyPlain({ ...login, host: m.host, port: m.ports.plain }));
  });

  test('connectKeyLocal: key login over IPC serves a request', async () => {
    const { m, login } = await fixture();
    await requestAndClose(await ShamirClient.connectKeyLocal({ ...login, addr: m.ipcAddr }));
  });

  test('key login server teardown', async () => {
    if (fixturePromise === null) return;
    let started = null;
    try {
      started = await fixturePromise;
    } catch (_) {
      return; // start failed and already stopped its server
    }
    await started.m.stop();
  });
};
