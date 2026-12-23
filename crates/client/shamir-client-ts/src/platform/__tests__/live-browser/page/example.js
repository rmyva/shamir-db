import {
  Batch,
  Query,
  connect,
  connectWithKey,
  filter,
  generateBrowserKeyCredential,
  loadBrowserKeyCredential,
  reconnect,
} from '@shamir/client/browser';

// The page's origin must be in the server's `browser_origin_allowlist`.
const host = location.hostname;

export function signIn({ port, username, password, trustedPin }) {
  return connect({ host, port, username, password, trustedPin });
}

function inCity(city) {
  return Batch.create('find')
    .add('people', Query.from('people').where(filter.eq('city', city)))
    .build();
}

export async function findByCity(client, db, city) {
  const reply = await client.execute(db, inCity(city));
  return reply.results.people.records;
}

export async function watchCity(client, db, city) {
  const handle = client.db(db);
  const batch = handle
    .batch('watch')
    .subscribe('people', { store: 'main', table: 'people', where: (f) => f.eq('city', city) });
  const { subs } = await handle.runLive(batch);
  return subs.people;
}

export async function nextRow(subscription) {
  const { value } = await subscription.next();
  return (await subscription.nameData(value)).value;
}

// After a lost connection, in the same page: `state` is `client.reconnectState()`.
export function resume(port, state) {
  return reconnect({ host, port, ...state });
}

// The server answers no cross-origin request: the page is served from the REST authority.
export async function findOverRest(client, db, city) {
  const rest = await client.openRestSession(location.host);
  await rest.ping();
  const reply = await rest.execute(db, inCity(city));
  return reply.results.people.records;
}

// A non-extractable key, kept in IndexedDB under `id`. Enroll its public key from a
// native client: the server refuses key administration over the browser channel.
export async function createKey(id) {
  const generated = await generateBrowserKeyCredential({ id });
  if (!generated.ok) throw new Error(generated.message);
  return generated.credential;
}

// `kid` is the server's id of the enrolled key.
export async function signInWithKey({ port, username, kid, keyId, trustedPin }) {
  const stored = await loadBrowserKeyCredential(keyId);
  if (!stored.ok) throw new Error(stored.message);
  return connectWithKey({ host, port, username, kid, credentialKey: stored.credential, trustedPin });
}
