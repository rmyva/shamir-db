/**
 * Dictionaries over a real server: password login, key login and reconnect
 * each deliver them, the client names rows by them, and a field another writer
 * adds afterwards is learned by the read that meets it. A repository re-created
 * under the same name is read by the new dictionary.
 */

'use strict';

const crypto = require('crypto');
const { connectLocal, Ed25519Keypair, Query, write, ddl } = require('@shamir/client');
const { decodeDictionarySnapshots } = require('@shamir/client/numeric');
const { ShamirClient } = require('@shamir/client-node');
const { startMatrixServer } = require('../helpers/matrix-server');

module.exports = async function ({ test, assert, assertEq, fixtures }) {
  const TIMEOUTS = { connectTimeoutMs: 10000, handshakeTimeoutMs: 30000, requestTimeoutMs: 30000 };

  let fixturePromise = null;

  function passwordLogin(m) {
    return ShamirClient.connect({
      host: m.host,
      port: m.ports.tcp,
      serverName: 'localhost',
      username: m.user,
      password: m.password,
      acceptNewHost: true,
      ...TIMEOUTS,
    });
  }

  async function enrollKey(m) {
    const seed = crypto.randomBytes(32);
    const key = Ed25519Keypair.fromSeed(seed);
    const admin = await connectLocal({
      addr: m.ipcAddr,
      username: m.user,
      password: m.password,
      acceptNewHost: true,
    });
    try {
      const challenge = await admin.beginAuthKeyEnrollment(key.publicKey, 'napi dictionaries');
      const transcript = admin.authKeyEnrollmentTranscript(key.publicKey, challenge);
      const added = await admin.addAuthKey(challenge.challenge_id, key.publicKey, key.sign(transcript));
      return {
        host: m.host,
        port: m.ports.tcp,
        serverName: 'localhost',
        username: m.user,
        kid: added.key.kid,
        privateKey: seed,
        trustedPin: Buffer.from(admin.trustedPin()),
        ...TIMEOUTS,
      };
    } finally {
      await admin.close();
    }
  }

  // One server, one writer and one database, shared by the logins below.
  async function startFixture() {
    const m = await startMatrixServer();
    try {
      const writer = await passwordLogin(m);
      const db = await fixtures.setupDb(writer, 'dicts', ['t']);
      await fixtures.seed(writer, db, 't', [{ id: 'first' }]);
      return { m, writer, db, key: await enrollKey(m) };
    } catch (e) {
      await m.stop();
      throw e;
    }
  }

  function fixture() {
    if (fixturePromise === null) fixturePromise = startFixture();
    return fixturePromise;
  }

  async function readAll(client, db) {
    const resp = await client.execute(db, { id: 'all', queries: { r: Query.from('t').build() } });
    return resp.results.r.records;
  }

  /** `client` was delivered the dictionary; `word` is written only afterwards. */
  async function usesTheDeliveredDictionary(client, writer, db, word) {
    const delivered = decodeDictionarySnapshots(client.dictionarySnapshots())
      .find((s) => s.database === db && s.repo === 'main');
    assert(delivered !== undefined, 'the dictionary of the repository was delivered');
    const names = delivered.entries.map(([, name]) => name);
    assert(names.includes('id'), `delivered names: ${names}`);
    assert(!names.includes(word), 'the new word is not there yet');

    await fixtures.seed(writer, db, 't', [{ id: word, [word]: 1 }]);
    const row = (await readAll(client, db)).find((r) => r.id === word);
    assert(row !== undefined && Number(row[word]) === 1, `the row is named: ${JSON.stringify(row)}`);
  }

  test('password login, key login and reconnect each deliver and use the dictionaries', async () => {
    const { m, writer, db, key } = await fixture();
    const password = await passwordLogin(m);
    await usesTheDeliveredDictionary(password, writer, db, 'by_password');

    const keyed = await ShamirClient.connectKey(key);
    await usesTheDeliveredDictionary(keyed, writer, db, 'by_key');
    await keyed.close();

    const resumed = await password.reconnect({
      host: m.host,
      port: m.ports.tcp,
      serverName: 'localhost',
      ...TIMEOUTS,
    });
    await usesTheDeliveredDictionary(resumed, writer, db, 'by_reconnect');
    await resumed.close();
    await password.close();
  });

  test('a read of a re-created repository uses its dictionary', async () => {
    const { m, writer, db } = await fixture();
    try {
      const reader = await passwordLogin(m);
      assert((await readAll(reader, db)).length > 0, 'the rows before the replacement');

      await writer.execute(db, {
        id: 'drop',
        queries: { d: ddl.dropRepo(writer, db, 'main', { cascade: true }) },
      });
      await writer.execute(db, {
        id: 'make',
        queries: { mr: ddl.createRepo('main'), tb: ddl.createTable('t', { repo: 'main' }) },
      });
      await writer.execute(db, {
        id: 'w',
        queries: { w: write.upsert('t', { id: 'again' }, { extra: 'x', id: 'again' }) },
      });

      const rows = await readAll(reader, db);
      assertEq(rows.length, 1);
      assertEq(rows[0].id, 'again');
      assertEq(rows[0].extra, 'x');
      await reader.close();
    } finally {
      await writer.close();
      await m.stop();
    }
  });
};
