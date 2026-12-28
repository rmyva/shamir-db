/**
 * Password change and server identity through the napi client against a real
 * server: the old password dies, the new one logs in and sends a request, for
 * both key choices; the changing client reports the ended session.
 *
 * The napi binding has no enrollment call, so the login key is enrolled through
 * the TypeScript client over local IPC.
 */

'use strict';

const crypto = require('crypto');
const process = require('process');
const { connectLocal, Ed25519Keypair } = require('@shamir/client');
const {
  ShamirClient,
  ShamirDbError,
  PasswordChangedError,
  UnknownServerError,
} = require('@shamir/client-node');
const { startMatrixServer } = require('../helpers/matrix-server');

module.exports = async function ({ test, assert, assertEq, assertThrows }) {
  const TIMEOUTS = { connectTimeoutMs: 10000, handshakeTimeoutMs: 30000, requestTimeoutMs: 30000 };
  const OLD = 'correct horse battery staple';
  const NEW = 'donkey stapler paperclip';

  let matrixPromise = null;
  let adminPromise = null;
  let counter = 0;

  function matrix() {
    if (matrixPromise === null) matrixPromise = startMatrixServer();
    return matrixPromise;
  }

  function admin(m) {
    if (adminPromise === null) {
      adminPromise = ShamirClient.connect({
        ...tcpOptions(m, m.user, m.password),
        acceptNewHost: true,
      });
    }
    return adminPromise;
  }

  function tcpOptions(m, username, password) {
    return {
      host: m.host,
      port: m.ports.tcp,
      serverName: 'localhost',
      username,
      password,
      ...TIMEOUTS,
    };
  }

  // Every case changes the password of its own fresh user.
  async function freshUser(m) {
    counter += 1;
    const name = `pw-user-${process.pid}-${counter}`;
    await (await admin(m)).createScramUser(name, OLD, []);
    return name;
  }

  const login = {
    tcp: (m, u, p) => ShamirClient.connect({ ...tcpOptions(m, u, p), acceptNewHost: true }),
    ws: (m, u, p) =>
      ShamirClient.connectWs({ ...tcpOptions(m, u, p), port: m.ports.ws, acceptNewHost: true }),
    browser: (m, u, p) =>
      ShamirClient.connectWsBrowser({
        ...tcpOptions(m, u, p),
        port: m.ports.browser,
        origin: m.browserOrigin,
        caPem: m.caPem,
        acceptNewHost: true,
      }),
    plain: (m, u, p) =>
      ShamirClient.connectPlain({
        host: m.host,
        port: m.ports.plain,
        username: u,
        password: p,
        acceptNewHost: true,
        ...TIMEOUTS,
      }),
    local: (m, u, p) =>
      ShamirClient.connectLocal({
        addr: m.ipcAddr,
        username: u,
        password: p,
        acceptNewHost: true,
        ...TIMEOUTS,
      }),
  };

  async function enroll(m, username) {
    const seed = crypto.randomBytes(32);
    const key = Ed25519Keypair.fromSeed(seed);
    const owner = await connectLocal({
      addr: m.ipcAddr,
      username,
      password: OLD,
      acceptNewHost: true,
    });
    try {
      const challenge = await owner.beginAuthKeyEnrollment(key.publicKey, 'napi password e2e');
      const transcript = owner.authKeyEnrollmentTranscript(key.publicKey, challenge);
      const added = await owner.addAuthKey(challenge.challenge_id, key.publicKey, key.sign(transcript));
      return {
        host: m.host,
        port: m.ports.tcp,
        serverName: 'localhost',
        username,
        kid: added.key.kid,
        privateKey: seed,
        trustedPin: Buffer.from(owner.trustedPin()),
        ...TIMEOUTS,
      };
    } finally {
      await owner.close();
    }
  }

  async function closeQuietly(c) {
    if (!c) return;
    try {
      await c.close();
    } catch (_) {
      /* best-effort cleanup */
    }
  }

  // Change the password over `transport` and check what both passwords do then.
  async function changeAndCheck(m, transport, username, activeKeys) {
    const changer = await login[transport](m, username, OLD);
    let after = null;
    try {
      await assertThrows(
        () => changer.changePassword('not the current password', NEW, activeKeys),
        (e) => e instanceof ShamirDbError && e.code === 'access_denied',
        'a wrong old password is refused'
      );
      await changer.ping();
      await changer.changePassword(OLD, NEW, activeKeys);
      await assertThrows(
        () => changer.ping(),
        (e) => e instanceof PasswordChangedError,
        'the client reports the ended session'
      );
      await assertThrows(() => login[transport](m, username, OLD), undefined, 'the old password is dead');
      after = await login[transport](m, username, NEW);
      await after.ping();
    } finally {
      await closeQuietly(after);
      await closeQuietly(changer);
    }
  }

  for (const activeKeys of ['keep_active', 'revoke_all']) {
    test(`changePassword with ${activeKeys}: passwords and the login key`, async () => {
      const m = await matrix();
      const username = await freshUser(m);
      const keyLogin = await enroll(m, username);
      const byKey = await ShamirClient.connectKey(keyLogin);
      try {
        await byKey.ping();
        await changeAndCheck(m, 'tcp', username, activeKeys);
        await assertThrows(() => byKey.ping(), undefined, 'the key session ended');
      } finally {
        await closeQuietly(byKey);
      }
      if (activeKeys === 'keep_active') {
        const again = await ShamirClient.connectKey(keyLogin);
        try {
          await again.ping();
        } finally {
          await closeQuietly(again);
        }
      } else {
        await assertThrows(() => ShamirClient.connectKey(keyLogin), undefined, 'the key is revoked');
      }
    });
  }

  for (const transport of ['ws', 'browser', 'plain', 'local']) {
    test(`changePassword binds the channel of the ${transport} session`, async () => {
      const m = await matrix();
      await changeAndCheck(m, transport, await freshUser(m), 'keep_active');
    });
  }

  test('changePassword without a key choice sends nothing', async () => {
    const m = await matrix();
    const username = await freshUser(m);
    const client = await login.tcp(m, username, OLD);
    try {
      await assertThrows(() => client.changePassword(OLD, NEW), (e) => e instanceof TypeError);
      await client.ping();
    } finally {
      await closeQuietly(client);
    }
  });

  test('an unknown server is refused with its pin, which is then accepted', async () => {
    const m = await matrix();
    const pin = Buffer.from((await admin(m)).serverPubKeyPin());
    const refused = await assertThrows(
      () => ShamirClient.connect(tcpOptions(m, m.user, m.password)),
      (e) => e instanceof UnknownServerError
    );
    assert(refused.presentedPin.equals(pin), 'the presented pin is the server pin');
    const client = await ShamirClient.connect({
      ...tcpOptions(m, m.user, m.password),
      trustedPin: refused.presentedPin,
    });
    try {
      await client.ping();
      assertEq(client.serverPubKeyPin().toString('hex'), pin.toString('hex'));
    } finally {
      await closeQuietly(client);
    }
  });

  test('password change server teardown', async () => {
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
