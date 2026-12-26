/** The steps the live test drives in this page; `example.js` is the code under test. */
import {
  Batch,
  connect,
  deleteBrowserKeyCredential,
  loadBrowserKeyCredential,
  reconnect,
  write,
} from '@shamir/client/browser';
import * as app from './example.js';

let client;
let subscription;
let state;

/** The options that select the QUIC listener, its certificate given by hash. */
function overWebTransport(certificateHash) {
  return {
    transport: 'webtransport',
    webTransport: {
      serverCertificateHashes: [{ algorithm: 'sha-256', value: Uint8Array.from(certificateHash) }],
    },
  };
}

const steps = {
  async signInWebTransport({ port, username, password, pin, certificateHash }) {
    client = await connect({
      host: location.hostname,
      port,
      username,
      password,
      trustedPin: Uint8Array.from(pin),
      ...overWebTransport(certificateHash),
    });
    return { origin: location.origin, sessionIdLength: client.sessionId().length, pin: client.trustedPin() };
  },

  async resumeWebTransport({ port, certificateHash }) {
    state = client.reconnectState();
    const before = client.generation();
    await client.close();
    client = await reconnect({ host: location.hostname, port, ...state, ...overWebTransport(certificateHash) });
    return { before, after: client.generation() };
  },

  async staleResumeWebTransport({ port, certificateHash }) {
    let stale;
    try {
      stale = await reconnect({
        host: location.hostname,
        port,
        ...state,
        ...overWebTransport(certificateHash),
      });
    } catch (error) {
      if (error.name === 'ReconnectRequiredError') {
        return { refused: error.name, requiresPrimaryLogin: error.requiresPrimaryLogin === true };
      }
      throw error;
    }
    await stale.close();
    throw new Error('a stale handle must not open a session');
  },

  async signIn({ port, username, password, pin }) {
    client = await app.signIn({ port, username, password, trustedPin: Uint8Array.from(pin) });
    return { origin: location.origin, sessionIdLength: client.sessionId().length, pin: client.trustedPin() };
  },

  async insert({ db, rows }) {
    await client.execute(db, Batch.create('add').add('rows', write.insert('people', rows)).build());
  },

  find: ({ db, city }) => app.findByCity(client, db, city),

  async watch({ db, city }) {
    subscription = await app.watchCity(client, db, city);
  },

  nextPush: () => app.nextRow(subscription),

  async keepState() {
    state = client.reconnectState();
    return { generation: client.generation() };
  },

  ping: () => client.ping(),

  async resume({ port }) {
    client = await app.resume(port, state);
    return { generation: client.generation() };
  },

  findOverRest: ({ db, city }) => app.findOverRest(client, db, city),

  async createKey({ id }) {
    const credential = await app.createKey(id);
    const key = credential.privateKey();
    const exported = await crypto.subtle.exportKey('pkcs8', key).then(
      () => 'exported',
      (error) => error.name,
    );
    return { publicKey: credential.publicKey, extractable: key.extractable, exported };
  },

  async signWithKey({ id, message }) {
    const stored = await loadBrowserKeyCredential(id);
    if (!stored.ok) throw new Error(stored.message);
    return stored.credential.sign(Uint8Array.from(message));
  },

  async signInWithKey({ port, username, kid, keyId, pin }) {
    const fresh = client === undefined;
    client = await app.signInWithKey({ port, username, kid, keyId, trustedPin: Uint8Array.from(pin) });
    return { fresh, sessionIdLength: client.sessionId().length };
  },

  logout: () => client.logout(),

  async forgetKey({ id }) {
    const deleted = await deleteBrowserKeyCredential(id);
    const after = await loadBrowserKeyCredential(id);
    return { deleted, after: after.ok ? 'still stored' : after.code };
  },
};

window.live = {
  /** One step; the outcome as JSON, a thrown error by its public fields. */
  async run(name, args) {
    const wire = (_key, value) =>
      typeof value === 'bigint' ? value.toString() : value instanceof Uint8Array ? Array.from(value) : value;
    try {
      return JSON.stringify({ ok: true, value: (await steps[name](args)) ?? null }, wire);
    } catch (error) {
      const { name: errorName, message, reason, code } = error ?? {};
      return JSON.stringify({ ok: false, error: { name: errorName, message, reason, code } });
    }
  },
};
