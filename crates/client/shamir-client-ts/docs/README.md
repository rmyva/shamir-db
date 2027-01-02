# @shamir/client

Pure-TypeScript client for **ShamirDB** — one shared platform-agnostic core with thin Node.js and Browser adapters over WebSocket + MessagePack + SCRAM-Argon2id authentication. No native bindings required.

Node IPC `connectLocal` is not available in the browser entry.

For authoring and applying application schema migrations (`ApplicationMigrationSet`, `status` / `plan` / `applyNext`, the no-blind-retry rule), see [Application schema migrations](./SCHEMA_MIGRATIONS.md).

---

## Install

The package is not published to npm yet. A release carries it as
`shamir-client-ts-<tag>.tgz`: check the checksum and the signature first, as
[deploy/VERIFY.md](../../../../deploy/VERIFY.md) of the release tag says, then

```bash
npm i ./shamir-client-ts-<tag>.tgz
```

Or build it from the repository and install it by path:

```bash
cd crates/client/shamir-client-ts && npm ci && npm run build
# then, in your project:
npm i /path/to/shamir-db/crates/client/shamir-client-ts
```

Dependencies (`ws`, `@msgpack/msgpack`, `argon2-browser`, `@noble/*`) are installed automatically.

---

## Quick start (Node)

```ts
import {
  connect,
  Query,
  Batch,
  write,
  ddl,
} from '@shamir/client';

// Connect over WSS with SCRAM-Argon2id auth
const client = await connect({
  host: '127.0.0.1',
  port: 13760,
  username: 'admin',
  password: 'correct horse battery staple',
  tls: { rejectUnauthorized: false }, // loopback only; elsewhere pass `ca` (see Trust model)
  origin: 'https://127.0.0.1',
  acceptNewHost: true, // trust on first use; better: trustedPin (see Server identity)
});

// DDL: create database + table
await client.execute('default', {
  id: 'setup',
  queries: {
    db: ddl.createDb('my_app'),
  },
});
await client.execute('my_app', {
  id: 'tables',
  queries: {
    repo: { create_repo: 'main' },
    tbl: ddl.createTable('items'),
  },
});

// Insert a record
const ins = await Batch.create('ins')
  .add('i', write.insert('items', [{ id: 'A1', name: 'widget', qty: 10 }]))
  .execute(client, 'my_app');

// Read it back
const resp = await Batch.create('read')
  .add('r', Query.from('items'))
  .execute(client, 'my_app');
console.log(resp.results.r.records); // [{ id: 'A1', name: 'widget', qty: 10 }]

await client.close();
```

### Native transports (Node only): TCP+TLS and native WebSocket

`connect()`, `connectWithKey()` and `reconnect()` accept `transport?: 'ws-browser' | 'webtransport' | 'tcp' | 'ws-native' | 'tcp-plain'` (for `'webtransport'` see [WebTransport](#webtransport-quic)). The default stays `'ws-browser'` (the browser-profile WebSocket). `'tcp'` connects to a listener `kind: tcp, profile: tls_exporter`; `'ws-native'` connects to `wss://host:port/shamir/v1` (listener `kind: ws, profile: tls_exporter, path: /shamir/v1`, subprotocol `shamir-v1`, no Origin header). `'tcp-plain'` connects to a listener `kind: tcp, profile: plain` — plain TCP with no TLS, loopback only. A non-loopback host is refused client-side, before any socket is opened (same rule as the Rust `connect_plain`); `tls` options throw with this transport. The channel binding is `{ TCP, 0x00 }` with the zero exporter. For `'tcp'` and `'ws-native'` the channel binding is the real TLS exporter (label `EXPORTER-ShamirDB-AUTH-v1`). `changePassword` works over these sessions. `tls.ca` (PEM of the CA certificate to trust) is valid for `'tcp'`, `'ws-native'` and, in Node, `'ws-browser'`; `tls.rejectUnauthorized` defaults to `true`. The native transports are not supported in the browser entry, and `tls.ca` is refused there.

Trust model: TLS certificate verification (`rejectUnauthorized: true` plus `ca`) plus the server's Ed25519 identity. The `'ws-browser'` profile is not bound to the TLS channel, so there the pin does not replace the certificate check: in Node, `rejectUnauthorized: false` on it is refused unless the host is loopback. Every session handshake verifies `identity_sig`; pass `trustedPin` — the pin of a previous connection — to pin the server (recommended hardening); a mismatch throws `ServerIdentityChangedError` before any data flows. No unknown server is trusted by default: without `trustedPin`, `connect` / `connectLocal` throw `UnknownServerError` before any password-derived byte is sent. Its `presentedPin` is the pin the server presented: show it to the user, then retry with `trustedPin: error.presentedPin`, or pass `acceptNewHost: true` for trust-on-first-use. Key login and reconnect require the pin and have no trust-on-first-use. `reconnect` verifies the server's challenge signature, the pin/expected identity key, expiry, audience, binding mode and echoes before the holder proof is signed — see [Reconnect](#reconnect). See the [client matrix](../../../../docs/guide-docs/guide/client-matrix.md). Over `'tcp-plain'` and IPC (binding mode `0x00`) the channel binding enters the auth_message and activation transcript as the zero exporter; TLS-exporter transports (`'tcp'`, `'ws-native'`) bind the real exporter.

```ts
import { connect, reconnect } from '@shamir/client';
import { readFileSync } from 'node:fs';

const host = '127.0.0.1';
const port = 13760;
const ca = readFileSync('server-cert.pem', 'utf8');
// Pin of the server identity, SHA256(server_pub_key), 32 bytes, from a trusted source.
const trustedPin = readFileSync('server.pin');

// TCP + TLS 1.3
const client = await connect({
  host, port, username: 'admin', password: 'correct horse battery staple',
  transport: 'tcp',
  tls: { ca },
  trustedPin,
});

// Native WebSocket (wss://host:port/shamir/v1)
const wsClient = await connect({
  host, port, username: 'admin', password: 'correct horse battery staple',
  transport: 'ws-native',
  tls: { ca },
  trustedPin,
});

// Reconnect with the in-memory session state (see Reconnect)
const resumed = await reconnect({
  host, port, transport: 'tcp', tls: { ca },
  ...client.reconnectState(),
});
```

### Server identity

First contact without a pin is refused; the application decides whether to trust
the server. A later mismatch throws `ServerIdentityChangedError` and no session
is established.

```ts
import { connect, UnknownServerError } from '@shamir/client';

const options = {
  host, port, username: 'admin', password: 'correct horse battery staple',
  transport: 'tcp' as const, tls: { ca },
};
let client;
try {
  client = await connect(options);
} catch (err) {
  if (!(err instanceof UnknownServerError)) throw err;
  // Show err.presentedPin to the user; continue only after confirmation.
  client = await connect({ ...options, trustedPin: err.presentedPin });
}
const pin = client.trustedPin(); // SHA256(server_pub_key): persist it
```

A signed rotation of the server key is never accepted silently. It is the same
`ServerIdentityChangedError`, carrying it in `error.rotation` (`previousPin`, `newPin`,
`transitionUntilNs`): confirm it, then log in with `trustedPin: newPin`. A
password login also exposes the server's hints: `client.rotationInProgress()`
(an overlap is running) and `client.kdfUpgradeRequired()` (change the password
to upgrade its Argon2id parameters).

### Plain TCP (loopback only) and reconnect over local IPC

```ts
import { connect, reconnect, reconnectLocal } from '@shamir/client';

// Plain loopback TCP (listener `kind: tcp, profile: plain`): no TLS options.
const plain = await connect({
  host: '127.0.0.1', port: 13761,
  username: 'admin', password: 'correct horse battery staple',
  transport: 'tcp-plain',
  trustedPin,
});

// Reconnect over plain TCP (in-memory session state, generation + 1)
const r1 = await reconnect({
  host: '127.0.0.1', port: 13761,
  ...plain.reconnectState(),
  transport: 'tcp-plain',
});

// Reconnect over local IPC (Unix domain socket / Windows Named Pipe)
const local = await reconnectLocal({
  addr: '/run/shamir/shamir.sock', // Windows: '\\\\.\\pipe\\shamir'
  ...r1.reconnectState(),
});
```

`reconnectLocal({ addr, handle, holder, trustedPin, internalIdentity, ... })` is the Node-only IPC counterpart of `reconnect` — the same `ReconnectSessionOptions` as `reconnect` plus the IPC address.

---

## Authentication and sessions

### Password login: SCRAM-Argon2id v2 + mandatory activation

`connect` performs SCRAM-Argon2id v2 followed by a **mandatory session activation
exchange**. The server does not enter the request loop before activation
completes.

1. **`auth_init`** — positional 4-element MessagePack array
   `[username, client_nonce(32), binding_mode, version]`.
2. **`challenge`** — the server returns salt/KDF parameters (`memory_kb ≤ 262144`,
   `time ≤ 8`, `parallelism ≤ 8`, `argon2_version = 0x13`) plus its 32-byte
   server nonce; these are pre-validated client-side.
3. **`client_proof`** — Argon2id derives the salted password; the client proves
   possession of the password via the canonical SCRAM transcript.
4. **`auth_ok`** — 11 positional slots carrying the server signature, server
   public key, 64-byte Ed25519 `identity_sig`, internal identity, expiry and
   per-repo dictionary snapshots. **No tickets exist** — the session is
   established only after activation.

The challenge signature and the pin are checked before the password is used
(without a pin and without `acceptNewHost` the login stops there with
`UnknownServerError`). The server identity is then verified (pin check, strict
Ed25519 verify of `identity_sig`) **before activation**; a failure throws
`ServerIdentityChangedError`.

**Activation** is challenge → confirm → grant:

- The server sends an activation challenge (32-byte challenge + expiry, echo of
  the session identity); an expired challenge throws `SessionAuthError`.
- The client derives the holder key as
  `HKDF-SHA256(ikm = SCRAM client key, salt = sha256(auth_message),
  info = 'SESSION_ACTIVATION_HOLDER_V1')` and sends an HMAC confirmation over
  the activation transcript, which binds the challenge, session identity,
  **audience**, optional **origin** and the channel-binding profile.
- The server replies with the activation grant: the session handle, generation,
  generation nonce, connection nonce, internal identity, expiry, query version
  and dictionaries.

The **`audience`** option (default `'shamir-db'`) and the activation **`origin`**
must match the server's `SessionSettings` (`audience`, `origin`). `origin` is
the browser web origin (default: `location.origin` in a browser, else
`https://${host}`) and is bound into the
activation transcript for `ws-browser` and `webtransport` only; it is absent for the native and
IPC transports (`tcp`, `ws-native`, `tcp-plain`, `connectLocal`).

### Key login: `connectWithKey` (Ed25519 credential)

Primary login with an Ed25519 authentication key (`hello → challenge → proofs →
grant`) via `connectWithKey`. Options: `username`, `kid`, `credentialKey` (the
user's stored credential key handle, e.g. from
`generateBrowserKeyCredential`), `canonicalAuthority` (defaults to
`canonicalAuthorityFor(host, port)`, i.e. `host:port`; the listener must answer
to it: its `authority` setting, or on an unset loopback listener its address or
`localhost` with the same port), `origin`, `audience`,
`trustedPin` (required: key login never trusts on first use),
`transport`/`tls` (shared with `ConnectOptions`). The client
generates an ephemeral session signing key; the grant's holder is an Ed25519
signer over that key.

Node only: `connectLocalWithKey({ addr, username, kid, credentialKey,
trustedPin })` is the same login over local IPC; `canonicalAuthority` defaults
to `addr`.

The server identity pin is **verified before any signing**: an invalid signature
or pin mismatch throws `ServerIdentityChangedError`. As with password login, a
signed rotation of the server key is not accepted silently: the login is refused
and the error's `presentedPin` is the new key's pin. Confirm it through a
trusted channel and retry with it.

### Browser key layer (`@shamir/client/browser`)

The browser entry re-exports `src/platform/browser-key`:

- `detectBrowserKeySupport(env?)` runs a **real feature test** — non-extractable
  Ed25519 key generation, raw public-key export, a sign/verify round trip, and
  an IndexedDB structured-clone round trip (the stored private key must still be
  non-extractable and produce an identical signature). It returns a typed
  `{ ok: true, algorithm: 'Ed25519', nonExtractable: true, indexedDb: true }`
  or `{ ok: false, code, message }` (`webcrypto_unavailable`,
  `ed25519_unsupported`, `nonextractable_not_enforced`, `signing_failed`,
  `indexeddb_unavailable`, `indexeddb_roundtrip_failed`). It never throws.
- `generateBrowserKeyCredential`, `loadBrowserKeyCredential`,
  `listBrowserKeyCredentials`, `deleteBrowserKeyCredential`,
  `browserKeyCredentialSigner`, `WebCryptoEd25519Credential` and the store
  helpers (`saveBrowserCredential`, `loadBrowserCredential`,
  `listBrowserCredentials`, `deleteBrowserCredential`,
  `clearBrowserCredentials`, `browserKeyStoreAvailable`).
  A delete resolves `false` when there was no such key and rejects when it
  could not be carried out.

The private key is a **non-extractable WebCrypto `CryptoKey`** persisted in
IndexedDB — it is never extractable and the helpers **refuse extractable
keys**. Supported algorithm: **Ed25519 only** (no P-256). When
`detectBrowserKeySupport` returns `ok: false`, the caller receives the typed
failure and may choose password login **explicitly** (`connect`); there is
never a silent fallback and never an extractable key.

```ts
import {
  connectWithKey, detectBrowserKeySupport, generateBrowserKeyCredential,
} from '@shamir/client/browser';

const support = await detectBrowserKeySupport();
if (!support.ok) {
  // caller decides: fall back to password login explicitly
  const client = await connect({ host, port, username, password, trustedPin });
} else {
  const generated = await generateBrowserKeyCredential({ id: 'laptop' });
  if (!generated.ok) throw new Error(generated.message);
  // `kid` is the server-side credential id from auth-key enrollment;
  // the browser credential's `record.id` is its local handle.
  const client = await connectWithKey({
    host, port,
    username: 'admin',
    kid,
    credentialKey: generated.credential,
    trustedPin,
  });
}
```

### Requests: proof-carrying frames

Every request is one proof-carrying frame
`[4, canonical authenticated envelope, holder proof]` over the per-connection
sequence **starting at 0**. The 7-element positional envelope is
`[handle_digest, generation, connection_nonce, generation_nonce, sequence,
nil|request_id, body]`; the holder proof (Ed25519, kind 1, or HMAC, kind 2)
signs the transcript over those fields plus the SHA-256 of the exact envelope
bytes. Sequence numbers are claimed and signed/sent in **actual write order**
(the request loop is a serialized chain). Server replies are
`[1, rid?, res]` responses, `[2, rid?, error]` errors and `[3, push]`
subscription pushes; the old role-0 request envelopes are gone.

### Reconnect

`reconnect` (and the Node-only `reconnectLocal`) re-establish a connection from
the **in-memory session state** of a live `ShamirClient`:
`client.reconnectState()` returns the session handle, the holder signer, the
server pin (`trustedPin`) and the session's `internalIdentity`; a grant naming
another identity is refused. A call without the pin is refused before anything
is sent.

1. Send the reconnect request (handle, client nonce, audience, origin,
   binding profile, expected server identity version).
2. Verify the server's fresh challenge **before any signing**: signature,
   pin/expected identity key, expiry, audience, binding mode, handle digest,
   nonce/echo and listener-profile checks.
3. Sign the holder proof, receive the successor grant. The generation
   increments by exactly one and the handle **rotates** to a new one.

The handle and holder live **in memory only** — never persisted, never logged,
and redacted in debug output (`SessionHandle.toString()` is
`SessionHandle(<REDACTED>)`). There are no resumption tickets and no separate
session-rotation wire op: reconnect itself rotates the generation. If the
successor handle/holder is lost (process restart etc.), or the reconnect is
rejected or the connection is lost, the caller gets `ReconnectRequiredError`
(`.requiresPrimaryLogin === true`) — or `ServerIdentityChangedError` for
identity-security failures — and **must perform a primary login** (`connect`
or `connectWithKey`); there is never an automatic fallback.

```ts
import { connect, reconnect, ReconnectRequiredError } from '@shamir/client';

let client = await connect({ host, port, username, password, trustedPin });

// After a connection loss:
try {
  client = await reconnect({ host, port, ...client.reconnectState() });
} catch (err) {
  if (err instanceof ReconnectRequiredError) {
    client = await connect({ host, port, username, password, trustedPin }); // primary login
  } else {
    throw err; // e.g. ServerIdentityChangedError
  }
}
```

### Ending a session

```ts
await client.logout();                           // this session
await client.logout({ otherSessions: true });    // this one and every other session of the user
await admin.kickSessions('bob');                 // every session of bob; superuser only
await admin.kickSessions('bob', sessionHandle);  // one, by its `session_handle` in listActivity
```

`logout()` ends the session on the server, erases the handle, holder key and
identity held in memory, and closes the client; later requests reject with
`LoggedOutError`. The secrets are erased even when the server does not confirm.
Login keys enrolled in the browser (IndexedDB) are not deleted.

`close()` ends the session too, so its place (16 per account) is free at once.
A client whose session is to be resumed — `reconnectState()`, `sessionHandle()`
or `holderSigner()` was taken — only closes, and `disconnect()` always does.

The server drops a connection that sends nothing for 10 minutes and a session
idle for 15, so the client pings by itself after three quiet minutes;
`setKeepalive(ms)` changes the period and `setKeepalive(null)` switches it off.
If a quiet keepalive ping receives no reply for 30 seconds, the channel closes
with `ConnectionLostError`: pending sent writes have an unknown outcome, while
reads have `unknownOutcome: false`. Later calls send nothing. The timer never
keeps a Node process running.

A login the server closes without a reply throws `LoginRefusedError`: logins are
throttled (10 per second per address range), locked out after repeated
failures, and an account has at most 16 sessions.

A session also ends
with a password change, a revoked authentication key (every session of that
user), a change of the user's superuser or replicator flag, a server restart,
15 minutes without requests, or 8 hours after the primary login.

### Changing the password

```ts
// Routine change: the login keys keep working.
await client.changePassword(oldPassword, newPassword, 'keep_active');

// Suspected break-in: revoke every login key as well.
await client.changePassword(oldPassword, newPassword, 'revoke_all');
```

The third argument is mandatory and has no default; a missing or unknown value
throws `TypeError` before anything is sent.

| `activeKeys` | What happens to the account's active login keys |
|---|---|
| `'keep_active'` | They stay usable. |
| `'revoke_all'` | Every one is revoked and never comes back; enroll new keys afterwards. |

With either value every session of the user ends, this one included: the
client closes itself, later requests reject with `PasswordChangedError`, and
the next step is `connect` with the new password. A wrong old password is a
`ShamirDbError` with code `access_denied`. A new password needs 12 to 1024
characters, not only whitespace and not one repeated character; otherwise
`TypeError` and nothing is sent. After a suspected break-in use `'revoke_all'` — a
key added through a stolen session would otherwise outlive the new password.
For a routine change use `'keep_active'`, then check the key list
(`listAuthKeys()`) and revoke the ones you do not recognise.

A session opened with the server's one-time bootstrap token passes that token as
`oldPassword`: this is how the first administrator chooses a password, once.

### Admin HMAC and changePassword

`hmacTagHex(canonical)` (the destructive-op intent tag) and the `changePassword`
key are derived from the **internal identity** (`client.sessionId()`), never
from the opaque session handle.

### Errors and lost replies

Every failure of a call is typed. A write whose reply was lost has an **unknown
outcome**: it is never marked retryable; reconcile before repeating it.
`isOutcomeUnknown(error)` answers that for any error.

| Error | When | `retryable` |
|---|---|---|
| `ShamirDbError` (`VisibilityError`) | the server refused the request; `code`, `clientAction` | by code; never with `unknownOutcome` |
| `ShamirServerError` | session envelope error: `session_expired`, `session_invalidated`, `rate_limited`, `application_error` | `rate_limited` only |
| `ConnectionLostError` (`connection_closed`) | the connection ended before the reply | no |
| `ShamirTimeoutError` (`client_timeout`) | no reply within `requestTimeoutMs`, or a `connect`/`handshake` deadline | reads only |
| `ShamirAbortError` (`name: 'AbortError'`) | the call's `AbortSignal` fired | no |
| `SubscriptionOverflowError` | a live-subscription queue exceeded `maxQueuedEvents` | no |
| `SubscriptionEndedError` | the server ended a subscription with `closed` or `slow_consumer` | no |

Connection and handshake deadlines are the same in every SDK: `connectTimeoutMs`
defaults to 10 s and `handshakeTimeoutMs` (the whole login, dial included) to
30 s. For requests without a batch-specific deadline, `requestTimeoutMs`
defaults to 35 s; `0` disables the deadline. A reconnect from
`reconnectState()` keeps the request deadline, and `openRestSession` takes it.

Normal TypeScript batches use the effective `max_execution_time_secs` plus five
seconds as their default client deadline; the server clamps the limit to 1–3600
seconds. An explicit `requestTimeoutMs` overrides it. Long operations retain
their existing no-deadline default unless `requestTimeoutMs` is set.

A long operation is run by the server to completion, so a request that carries
one has no deadline unless `requestTimeoutMs` is set, and a set one applies to
it too: index create or rename, table rename, a schema change, migration start,
apply and commit, history purge, function and validator compilation, also
inside a nested batch or `for_each`.

A batch that is not transactional commits each operation on its own but
answers one error. A refusal of such a batch that has a write and is not one
plain operation (a `for_each`, a sub-batch of several, a stored call and a
schema migration are not) carries `unknownOutcome: true` and is not retryable:
`[insert, rename table]` refused with `tx_conflict` has already inserted. The
codes the server gives only before the first operation keep their meaning:
`unsupported_query_version`, `read_only_replica`,
`online_backup_follower_read_only`, `visibility_wait_invalid`,
`unknown_repo_scope` that names its operation; `dictionary_mismatch` in a batch
without a stored call, whose own requests can be refused with it after it wrote;
in a batch without a schema migration `permission_denied`, `hmac_required` and
`hmac_mismatch`; `unknown_db`, `schema_migration_in_progress` and
`schema_migration_in_doubt` only if the batch also has no administrative write
and no stored call, which the server can refuse with them in their turn. A
transactional batch is all or nothing unless it holds administrative writes, which
commit outside the transaction and are not undone by a rollback. The same holds
for `txExecute`: its data operations only stage, but its administrative writes
commit at once.

1. `result_too_large`, `cancelled`, `wal_durability`, `wal_requires_reopen` and
   `internal` leave any write unknown; with a `subscribe` beside the write so do
   `unknown_table` and `server_busy`, because subscriptions start after the commit.
   After `timeout` nothing is left of one operation on records or of a transaction.
2. One administrative operation has several steps and commits on its own. Its
   refusal proves that nothing was done only with a code from before the first
   step: a missing right, a name that is taken or not there, another schema version.
3. `txCommit` refused with `tx_not_found` is unknown, too: an earlier commit whose
   reply was lost may have ended the transaction.

The whole rule, one for all clients, is in
[TRANSACTION_OUTCOMES.md](../../../../docs/guide-docs/client-server-protocol-spec/TRANSACTION_OUTCOMES.md#what-a-refusal-leaves-one-rule-for-all-clients).

A refusal of the server carries `unknownOutcome` as `true` or `false`. So do the
last four, `true` for a write that was already sent
(for `ShamirServerError` only with `application_error`: the others are refused
before execution). After a lost connection every later call rejects with
`ConnectionLostError`, sends nothing and has `unknownOutcome: false`.

Every call takes `{ signal }` as its last argument. A request not yet sent is
never sent; a sent one still runs on the server (`cancelRequest` stops a
running batch).

```ts
const controller = new AbortController();
const pending = client.execute('my_app', batch, undefined, { signal: controller.signal });
controller.abort(); // `pending` rejects with ShamirAbortError
```

- `SessionAuthError` — session-layer auth failure (activation, key login,
  reconnect, request proofs); carries a stable string `.code`.
- `ReconnectRequiredError` — `.requiresPrimaryLogin === true`; primary login
  required.
- `RestConfigError` — invalid REST client/transport configuration; not
  retryable.
- `RestNonceReuseError` — a one-use REST request nonce was reused.
- `RestNotSentError` — the request never left (for example, the listener's
  certificate is not the pinned one); nothing can have been applied.
- `RestHttpError` — non-200 REST status; `.status`, `.code`, and `.retryable`
  which is `true` **only for 408/429/503** with a known outcome.
  `.unknownOutcome` is `true` for a write answered with `500`, and for one
  answered with `408`/`429`/`503` unless the pinned server itself answered: a
  proxy (your own `fetch`, a browser) can give these after it forwarded the
  request.
- `RestUnknownOutcomeError` — the request was sent but the outcome could not be
  observed; `.unknownOutcome` is `true` for a write and `false` for a read,
  `.retryable === false`.

---

## REST transport (`RestClient`)

`RestClient` (from `core/protocol/rest`, exported by both `@shamir/client` and
`@shamir/client/browser`) speaks the HTTPS REST transport of
`TRANSPORT_HTTP.md`: one canonical authority and its `rest:<authority>`
audience.

- `POST /shamir/v1/request` headers: `Authorization: ShamirSession <handle wire>`,
  `X-Shamir-Rest-Nonce` (one-use, unpadded base64url of exactly 32 bytes),
  `X-Shamir-Proof` (holder proof over the transcript — kind byte ‖ proof,
  base64url), `X-Shamir-Request-Id` (canonical decimal u32),
  `Content-Type: application/msgpack`. The proof transcript
  (`SESSION_REST_REQUEST_V1`) binds the handle digest, generation, generation
  nonce, request nonce, audience, authority, method, path, content type,
  request id and **SHA-256 of the body** — the exact transmitted body bytes are
  what is hashed and covered by the proof (no re-encoding).
- The one-use nonce is checked against the instance's used set **before
  sending**; reuse throws `RestNonceReuseError` and nothing goes on the wire.
- Any fetch failure/timeout or lost reply **after** the send is a typed
  `RestUnknownOutcomeError` and is **never retried** — not under the same
  nonce (which would be rejected) and not under a fresh nonce (which could
  double-apply a write). The nonce is burned even when the reply is lost.
- A non-200 status maps to `RestHttpError`. Here `fetch` is the caller's, so a
  `408`/`429`/`503` to a write is `unknownOutcome: true` and not retryable.
- `ping()` performs `GET /shamir/v1/ping` and resolves only on 200.
- Configuration failures (non-canonical authority, audience not matching
  `rest:<authority>`, non-32-byte generation nonce, missing fetch) throw
  `RestConfigError`.

### `openRestSession` (the usual way)

A server with `security.rest_listener` enabled opens a REST session over an
authenticated connection:

```ts
const rest = await client.openRestSession('db.example.com:7443');
await rest.ping();
const reply = await rest.execute('my_app', batch.build()); // as client.execute
```

- Every request takes a one-use nonce over `client`, so the session lives as
  long as that connection.
- In Node the listener's certificate is pinned to the one the server names over
  the connection; `options.fetch` replaces that (a TLS-terminating proxy). The
  browser entry uses `globalThis.fetch`; the server sends no CORS headers, so it
  works only from a page whose origin is the REST authority.
- Transactions, cursors, subscriptions, replication and credential
  administration are refused (`RestHttpError`, status 403).

### `RestClient` (caller-supplied material)

`RestClient` takes **caller-supplied `RestSessionMaterial`**
(`handle`, `generation`, `generationNonce`, `audience`, `authority`, `holder`)
and a **one-use `requestNonce` per request** (raw 32 bytes or canonical
base64url string) issued by the server over the connection.

```ts
import { RestClient } from '@shamir/client';

const rest = new RestClient({
  platform, // your platform adapter (crypto); browser: WebCrypto adapter
  session: {
    handle: client.sessionHandle(),
    generation: client.generation(),
    // 32-byte generation nonce from the session grant (caller-held material;
    // `ShamirClient` exposes handle/holder/generation but not this raw nonce).
    generationNonce, // Uint8Array(32)
    audience: 'rest:shamir.example.com',
    authority: 'shamir.example.com',
    holder: client.holderSigner(),
  },
  requestTimeoutMs: 30_000, // default 35_000, `0` for none
});

await rest.ping();

const reply = await rest.request(msgpackBody, {
  requestNonce: crypto.getRandomValues(new Uint8Array(32)), // one-use
  requestId: 1, // optional; auto-incremented when omitted
});
```

---

## Bound handle (no connection threading)

After `const db = client.db('my_app')`, no call re-threads the connection:

```ts
const db = client.db('my_app');

// Read: one-shot rows or full QueryResult
const rows = await db.query('items').where(filter.eq('id', 'A1')).rows();   // → records[]
const qr   = await db.query('items').where(filter.eq('id', 'A1')).ex();     // → QueryResult

// Write: any op/builder → QueryResult
await db.run(write.insert('items', [{ id: 'B2', qty: 3 }]));
await db.run(write.update('items').where(filter.eq('id', 'B2')).set({ qty: 9 }));

// HMAC-gated DDL — signer injected internally
await db.dropTable('main', 'old_table');
await db.dropIndex('main', 'items', 'by_email', { unique: true });
await db.dropRepo('archive', { cascade: true });
await db.dropDb({ cascade: true });

// Batch with bound queries
const resp = await db.batch()
  .add('users',  db.query('users'))
  .add('orders', db.query('orders').where(filter.eq('user_id', filter.queryRef('@users', '[0].id'))))
  .transactional()
  .run();                                                                   // → BatchResponse
```

`client.db(name)` returns a `Db` instance that holds the connection and database name. All Layer-1 APIs (`filter.*`, `select.*`, `write.*`, `ddl.*`, `Query`, `Batch`) continue to work unchanged — the handle is purely additive.

### Transactions (auto-managed)

```ts
const db = client.db('my_app');

// Auto-commit on resolve; rollback only for callback failure
const receipt = await db.tx(async (t) => {
  await t.run(write.insert('acct', [{ id: 'a', bal: 100 }]));
  await t.run(write.update('acct').where(filter.eq('id', 'a')).set({ bal: 90 }));
  const rows = await t.query('acct').rows();   // reads inside the tx
});
// Inspect receipt.state and receipt.transaction.error; pending is committed.
// Rollback only on callback failure, never after a commit attempt.

// With options
const serializableReceipt = await db.tx(async (t) => { /* ... */ }, { isolation: 'serializable', repo: 'main' });
```

The callback receives a `Tx` handle whose operations route through `txExecute`. If the server reports `status === 'aborted'` or `'indeterminate'` at commit time, the wrapper throws a `ShamirDbError` carrying the outcome as `error.transaction`.

---

## Browser

```ts
import { connect, reconnect, detectBrowserKeySupport, connectWithKey, Query, Batch } from '@shamir/client/browser';

const client = await connect({
  host: 'db.example.com',
  port: 443,
  username: 'reader',
  password: 's3cret',
  trustedPin, // pin of the server identity, shipped with the application
  // origin defaults to location.origin (Origin header + activation transcript)
  // audience defaults to 'shamir-db' (must match the server's SessionSettings)
});

// Reconnect after a dropped socket uses the in-memory session material:
//   `client.reconnectState()` — handle, holder signer, server pin, identity
//   and the username (so `changePassword` works on the resumed client);
//   `client.generation()`     — increments by one per reconnect grant.
// The secrets are in-memory only: never persisted, never logged, redacted in
// debug output. If the handle/holder is lost (page reload etc.) the caller must do
// a primary login (`connect` or `connectWithKey`) — never an automatic
// fallback. The server identity pin for the next `connect` is
//   `client.serverPubKeyPin()` (same as `client.trustedPin()`) —
//   SHA256(server_pub_key), passed as `trustedPin`.
const resumed = await reconnect({
  host: 'db.example.com',
  port: 443,
  ...client.reconnectState(),
});
```

**Notes:**
- The browser entry point uses native `WebSocket` and `WebCrypto`/`argon2-browser`.
- There is no `rejectUnauthorized` in browsers — self-signed certificates must be OS-trusted (with `'webtransport'`, `serverCertificateHashes` is the other way).
- The server requires the `Origin` header to be in its `browser_origin_allowlist`; the same web origin is bound into the activation transcript.
- The browser entry exports `connect` (SCRAM + activation), `connectWithKey`, `reconnect`, the browser-key helpers (`detectBrowserKeySupport`, `generateBrowserKeyCredential`, …), the REST client and wire/credential primitives; it never pulls in Node-only modules. Key login and reconnect never fall back silently: unsupported key environments yield the typed `BrowserKeySupport` failure and a lost/rejected reconnect yields `ReconnectRequiredError`.

### WebTransport (QUIC)

`transport: 'webtransport'` connects `connect`, `connectWithKey` and `reconnect`
to the browser profile of a QUIC listener (`kind: quic, profile: tls_no_export`):
WebTransport over HTTP/3, `https://host:port/shamir/v1/browser`. The server
checks `Origin` as for the browser WebSocket. The session is the same as over
`'ws-browser'`: one bidirectional stream with `[u32_be length][payload]` frames,
binding mode `0x02`, the same login and messages. The server identity pin
applies unchanged.

```ts
import { connect } from '@shamir/client/browser';

const client = await connect({
  host: 'db.example.com',
  port: 443,
  username: 'reader',
  password: 's3cret',
  trustedPin,
  transport: 'webtransport',
  // Only for a certificate the browser does not trust by its CA:
  webTransport: { serverCertificateHashes: [{ algorithm: 'sha-256', value: certificateSha256 }] },
});
```

- `webTransport.serverCertificateHashes`: SHA-256 of the DER certificate. The
  browser accepts this only for an ECDSA certificate valid for less than two
  weeks, and not every browser has the option.
- `webTransport.implementation`: a `WebTransport` constructor used instead of
  the global one. `tls` options are refused with this transport.
- Without any implementation the call rejects with `WebTransportUnavailableError`
  (`code: 'webtransport_unavailable'`).
- A blocked UDP path ends in a `ShamirTimeoutError` of phase `'connect'`. There
  is no fallback to another transport or to HTTP/2.
- A second stream, a unidirectional stream or a datagram from the server ends
  the session.
- While the stream does not take a request, the next one waits unsent.

**Node.** Node has no `WebTransport`, so from Node use the Node package
(`shamir-client`) and its `quic` connection. Checked on 2026-12-25: the official
Node v24.22.2 build (Windows x64) has no `node:quic`, also with
`--experimental-quic` (`process.config.variables.node_use_quic` is `false`) and
no global `WebTransport`. In Node's
[`configure.py`](https://github.com/nodejs/node/blob/main/configure.py) QUIC is a
build option `--experimental-quic`, off by default (v24.x, v26.x, main). The
[`node:quic` documentation](https://nodejs.org/api/quic.html) marks the module
"1.0 - Early development" and lists WebTransport helpers as not implemented
(v26.x, main). This client uses nothing of it.

---

## Namespace imports

Each builder domain exports a single named namespace object. Import one object per domain and call methods off it:

```ts
import {
  // client
  connect, ShamirClient,
  // query
  Query, Batch,
  // filter
  filter,
  // select
  select,
  // write
  write,
  // ddl
  ddl,
  // admin
  admin,
  // call
  call,
} from '@shamir/client';

// Usage: filter.eq(...), select.field(...), write.insert(...), ddl.createDb(...), admin.chmod(...)
```

Individual function exports are still available for internal / advanced use (they power the namespace objects internally), but the recommended public API is the namespace style shown above.

---

## Query builder (OQL)

```ts
import { Query, filter, select } from '@shamir/client';
```

### from / withRepo

```ts
Query.from('items')                    // default repo ("main")
Query.withRepo('archive', 'orders')    // explicit repo
```

### select — fields and aggregations

```ts
// Column projection
Query.from('orders').select([select.field('user'), select.field('amount')])

// Aggregations
Query.from('orders').select([
  select.countAll('n'),
  select.sum('amount', { alias: 'total' }),
  select.avg('amount', { alias: 'mean' }),
  select.min('amount', { alias: 'lo' }),
  select.max('amount', { alias: 'hi' }),
])

// Library aggregate (e.g. median, stddev)
import { select } from '@shamir/client';
Query.from('orders').select([
  select.aggregateFn('median', 'amount', { alias: 'med' }),
])
```

### where / andWhere with filter constructors

```ts
Query.from('items').where(filter.eq('tag', 'red'))

// AND multiple conditions
Query.from('items')
  .where(filter.gt('qty', 5))
  .andWhere(filter.eq('tag', 'blue'))

// Nested field paths
Query.from('items').where(filter.eq(['addr', 'city'], 'NYC'))

// Combined
Query.from('items').where(
  filter.and([filter.eq('tag', 'blue'), filter.gt('qty', 10)])
)
```

### groupBy / having

```ts
Query.from('orders')
  .groupBy('user')
  .having(filter.gt('amount', 100))
  .select([select.field('user'), select.sum('amount', { alias: 'total' })])
```

### orderByAsc / orderByDesc / orderBy

```ts
Query.from('items').orderByAsc('score')
Query.from('items').orderByDesc('score')

// Multiple sorts
Query.from('items').orderBy([
  { field: ['bucket'], direction: 'asc' },
  { field: ['score'], direction: 'desc' },
])
```

For keyset page requirements and cursor behavior, see
[Pages](https://github.com/shamir-db/shamir-db/blob/master/docs/guide-docs/reference/OQL.md#pages).

### limit / offset / page

```ts
Query.from('items').orderByAsc('id').limit(5).offset(0)    // limit/offset
Query.from('items').page(1, 20)                             // 1-based page
```

### countTotal

```ts
Query.from('items').limit(3).offset(0).countTotal()
// → resp.results.r.pagination.total_count has the full count
```

### Temporal (MVCC)

```ts
import { atVersion, atTimestamp } from '@shamir/client';

Query.from('items').asOfVersion(42)          // number, or bigint above 2^53
Query.from('items').asOfTimestamp(1718000000000)
Query.from('items').history({ from: atVersion(10), to: atVersion(20), limit: 5 })
Query.from('items').withVersion()
```

---

## Writes

```ts
import { write, filter } from '@shamir/client';
```

### insert

```ts
write.insert('items', { id: 'A1', name: 'widget', qty: 10 })
write.insert('items', [{ id: 'A1', name: 'widget' }, { id: 'A2', name: 'gear' }])

// Get-or-create: `name` is the field set of a unique index (or a unique schema
// field). A record whose value exists returns that row and writes nothing.
write.insert('tags', [{ name: 'gold' }]).onConflictSelect(['name'])
```

### update (fluent builder)

```ts
write.update('items')
  .where(filter.eq('id', 'B2'))
  .set({ qty: 7 })
  .returning('changed')
  .build()
```

### upsert

```ts
write.upsert('items', { id: 'A1' }, { id: 'A1', name: 'widget-v2', qty: 99 })
```

The key looks for the record. A value left `undefined` in it is refused before
anything is sent; `null` looks for a record with `null` there.

### del

```ts
write.del('items', filter.eq('id', 'A1'))
```

---

## Numeric comparison limits

For ordering filters (`gt`, `gte`, `lt`, `lte`, `between`, and ordered
`value_compare` or `computed` comparisons), a positive `bigint` above
`i64::MAX` is lowered to a decimal `String`, which is not order-comparable with
an `Int`; the client rejects that comparison before sending. Equality retains
its exact comparison behavior.

## Batch

```ts
import { Batch, Query, write, filter } from '@shamir/client';
```

### Basics

```ts
const resp = await Batch.create('my-batch')
  .add('users', Query.from('users'))
  .add('orders', Query.from('orders'))
  .add('products', Query.from('products'))
  .execute(client, 'my_app');

resp.results.users.records;      // typed Record[]
resp.execution_plan;              // string[][] — stages
```

### Transactional

```ts
const resp = await Batch.create('tx')
  .add('ins_items', write.insert('items', [{ name: 'cross-item' }]))
  .add('ins_logs', write.insert('logs', [{ event: 'item_created' }]))
  .transactional()              // or .transactional('serializable')
  .execute(client, 'my_app');

resp.transaction.status;   // 'committed'
resp.transaction.tx_id;    // bigint, also when small
resp.transaction.abort_code; // number, only for an abort that has a code
resp.transaction.commit_version; // bigint, also when small; so is snapshot_version
```

### Options

```ts
Batch.create(1)
  .add('q1', Query.from('t'))
  .add('q2', write.insert('t', { id: 1 }), { returnResult: false })
  .add('q3', Query.from('t'), { after: ['q1', 'q2'] })
  .name('debug-label')
  .durability('synced')
  .returnOnly(['q1'])
  .limits({ max_queries: 50, max_dependency_depth: 10, max_total_queries: 100, max_page_size: 1000 })
  .build()
```

`limits` also takes `max_total_work` and `max_offset`; an omitted field takes
the server default. `name` is a local debug label and is not sent.

`Batch.returnAll(true)` is transmitted as `true`; if `returnAll` is unset,
the numeric wire value is `false`. Set the option explicitly when all results
are required.

## Cursors

```ts
const cursor = client.streamCursor('my_app', Query.from('items'), 100);
for await (const row of cursor) {
  cursor.setPageSize(500); // the next fetch asks for 500
}
```

The cursor gives all rows of the query. A query with `limit()`, `offset()`, `page()`
or `after()` is refused before anything is sent; leave the loop to stop earlier.

A fetch whose reply was lost (timeout, abort, closed connection) is not sent
again: the cursor keeps failing with that error, and `close()` releases it.

## Live queries

`Db.runLive(batch, { maxQueuedEvents })` sets the finite per-subscription
queue bound from 1 through 65,536; it defaults to 256. If the queue overflows,
iteration rejects with `SubscriptionOverflowError` after the retained events
drain. A separate pre-registration buffer holds pushes that arrive before the
subscription handle is registered; it is independently bounded to 256 frames per
subscription id, 1,024 frames in aggregate, and 32 MiB of data. If that buffer
loses pushes, iteration rejects with `SubscriptionOverflowError` after its
retained prefix drains, even when `maxQueuedEvents` is larger. A server `closed`
or `slow_consumer` end rejects with `SubscriptionEndedError` after earlier
queued events drain. Local iterator `return()` remains quiet. Reactive-error
events remain ordinary events for the application to inspect.

After overflow or a server-side terminal error, reconcile application state
from the last safe commit/version checkpoint (for example with `changesSince`
or a deliberate `fromVersion` resubscription), not from the subscription's
transport `seq`. Subscriptions are volatile and do not replay a missed suffix
automatically.

```ts
const { subs } = await db.runLive(
  db.batch().subscribe('open', { table: 'orders' }),
  { maxQueuedEvents: 512 },
);
try {
  for await (const event of subs.open) {
    if (done(event)) break;
  }
} finally {
  await subs.open.unsubscribe();
}
```

`break`, `return()` and the function returned by `on()` only stop reading in this
client; the server keeps the subscription until the connection closes or
`unsubscribe()` ends it.

## Point read, operator calls, replication

```ts
const row = await client.getRecord('my_app', 'main', 'items', id); // `_id` or 16 bytes

await client.operatorStatus();                        // superuser
await client.cancelRequest('my_app', requestId);      // ids come from listActivity
await client.cancelTx('my_app', txHandle);
await client.cancelCursorAdmin('my_app', cursorId);
await client.listShapeStats('my_app', { repo: 'main' });
await client.resetShapeStats('my_app', 'main');
await client.readLog('my_app');                       // superuser, see below
await client.readAudit('my_app');
await client.serverMetrics('my_app');

await client.startBackup('my_app', '/backups');       // path on the server
await client.backupStatus('my_app');
await client.cancelBackup('my_app');
await client.startExport('my_app', { repo: 'main' }); // needs `security.export_root`
await client.exportStatus('my_app');
await client.cancelExport('my_app');

await client.repl(replHello('follower-1'));           // replicator or superuser
await client.repl(replPull({ db: 'my_app', repo: 'main', fromVersion: 0, limit: 100 }));
```

Each of these has a builder (`cancelTx`, `startBackup`, `getRecord`, ...); an
admin builder is the sole operation of a standalone batch. Replication DDL
(`replicationProfile`, `publication`, `subscription`, `listPublications`,
`replicationStatus`, the signed `drop*`) goes into an ordinary batch.

### Query dependencies ($query)

Operations can reference results of earlier aliases via `filter.queryRef()`. Two forms:

**Single value** — extract a scalar from another query's result:

```ts
const db = client.db('my_app');

const resp = await db.batch()
  .add('user', db.query('users').where(filter.eq('name', 'Alice')))
  .add('orders', db.query('orders').where(
    filter.eq('user_id', filter.queryRef('@user', '[0].id')),
  ))
  .run();

resp.results.orders.records;     // Alice's orders
resp.execution_plan.length;       // 2 (user → orders)
```

**Column / IN-expansion** — pluck a whole column into an `in` filter:

```ts
const resp = await db.batch()
  .add('all', db.query('users'))
  .add('their_orders', db.query('orders').where(
    filter.in_('user_id', [filter.queryRef('@all', '[].id')]),
  ))
  .run();

resp.results.their_orders.records;  // every order whose user_id is in the users table
```

`filter.queryRef(alias, path?)` builds `{ $query, path? }`. Omit `path` to pass the full upstream result. The `execution_plan` reflects the dependency graph — independent ops are grouped into one stage, dependent ops form subsequent stages.

### Same-document field references ($ref)

```ts
filter.eq('city', filter.ref(['address', 'city']))  // { $ref: ['address', 'city'] }
```

---

## DDL + the HMAC intent-gate

Non-destructive DDL ops are plain function calls:

```ts
import { ddl } from '@shamir/client';

ddl.createDb('my_app')
ddl.createTable('items', { repo: 'main' })
ddl.createIndex('by_email', 'users', [['email']], { unique: true })
```

**Destructive ops** (`dropTable`, `dropDb`, `dropRepo`, `dropIndex`) require an HMAC tag derived from the session. Pass the connected `client` as the first `signer` argument — the builder calls `client.hmacTagHex()` internally:

```ts
import { ddl } from '@shamir/client';

// ddl.dropTable(signer, dbInUse, repo, table)
await Batch.create('drop')
  .add('d', ddl.dropTable(client, 'my_app', 'main', 'old_table'))
  .execute(client, 'my_app');

// ddl.dropDb(signer, db, { cascade? })
await Batch.create('drop-db')
  .add('d', ddl.dropDb(client, 'my_app', { cascade: true }))
  .execute(client, 'default');
```

The HMAC is a "did-you-mean-it" guard, not an additional authentication layer. The server rejects destructive ops that arrive without an HMAC (`hmac_required`) or with a wrong one (`hmac_mismatch`).

Dropping a function or validator, `replace`, `security: 'definer'` and secret
grants are gated too. Pass the client as `signer`, or let it tag the operation:

```ts
ddl.dropFunction('old_fn', { signer: client });
ddl.createFunction('fn', { source, replace: true, signer: client });
client.signOp('my_app', { drop_validator: 'v', if_exists: true }); // sub-batches too
```

`signOp(db, op)` returns a tagged copy for the database the batch runs on; an
operation the server cannot gate comes back unchanged. `canonicalBatchOp` and
`canonicalDbRequest` are exported for special cases.

---

## Access control + RBAC

```ts
import { admin } from '@shamir/client';
```

### ACL (POSIX-style)

```ts
admin.chmod(client, admin.refTable('my_app', 'main', 'items'), 0o644)
admin.chown(client, admin.refDatabase('my_app'), 1n)
admin.chgrp(client, admin.refTable('my_app', 'main', 'items'), 2)
```

### Users + roles

A role is a label on a user; there is no role object. These are HMAC-gated, so
the client comes first:

```ts
admin.createUser(client, 'alice', 'password123', { roles: ['reader'] })
admin.dropUser(client, 'alice')

admin.grantRole(client, 'reader', 'alice')
admin.revokeRole(client, 'reader', 'alice')
```

### Activity view

Use a SCRAM-authenticated client to list live activity. `scope: 'own'` returns
only the authenticated user's rows across their sessions; `scope: 'all'` requires
`ActivityView:Manage`.

```ts
import { listAllActivity, type ActivityPage } from '@shamir/client';

const sessions: ActivityPage = await client.listActivity('default', {
  scope: 'own', kind: 'sessions',
});

let requestCount = 0;
for await (const page of listAllActivity(client, 'default', {
  scope: 'own', kind: 'requests', limit: 50,
}, 10)) {
  requestCount += page.rows.length;
}
```

The server defaults to 256 rows per page, caps larger limits at 256, and rejects
`limit: 0`. To resume manually, pass the opaque optional `continuation` string
back unchanged with the same scope and kind. The iterator stops on an absent or
empty continuation or when it reaches `maxPages` (an integer from 1 to 1000).
The last yielded page can still have a continuation if the budget ran out.
Pages show live activity, not an atomic snapshot.

Rows use snake_case. Unsigned 64-bit values (handles, IDs, and nanosecond times)
are `bigint`; counts are `number`. Optional fields can be absent (for example,
`session_handle` on a request row). Activity rows contain metadata only: no
bearer tokens or prefixes, credentials, request filter values or literals,
database row contents, or message bodies.

### The server's log, audit log and metrics

Superuser only, read-only, and about the node the client is connected to; the
database only carries the request.

```ts
import type { LogRecord, ReadAuditRequest } from '@shamir/client';

// The newest warnings and errors in memory, newest first.
const page = await client.readLog('my_app', { min_level: 'warn', limit: 50 });

// What was written since, oldest first. The filters go along each time.
const later = await client.readLog('my_app', { min_level: 'warn', continuation: page.continuation });
if (later.restarted || later.lost > 0) console.warn('lines are missing in between');

// Every restore of the last day, through all pages.
const request: ReadAuditRequest = {
  event: 'restore',
  from_time_ns: BigInt(Date.now() - 86_400_000) * 1_000_000n,
};
do {
  const audit = await client.readAudit('my_app', request);
  for (const record of audit.records) console.log(record.seq, record.user, record.result, record.details);
  request.continuation = audit.continuation;
} while (request.continuation !== undefined);

const { samples, truncated } = await client.serverMetrics('my_app', { name_prefix: 'shamir_' });
const show = (line: LogRecord) => `${line.level} ${line.target}: ${line.message}`;
console.log(page.records.map(show), samples.length, truncated);
```

- A filter left out lets everything pass. Text filters hold at most 1024 bytes.
  Times are nanoseconds since the Unix epoch, so a time of today has to be a
  `bigint`. `limit: 0` is refused, a larger number than the maximum counts as it.

  | Call | Default | Maximum |
  |---|---|---|
  | `readLog` | 100 | 1024 |
  | `readAudit` | 100 | 1000 |
  | `serverMetrics` | 1000 | 10000 |

- A `continuation` is opaque: send it back unchanged with the same filters (and
  the same `source`). Only a missing one ends the walk: a page can be empty and
  still have one. The error `cursor_expired` means that the server can no longer
  go on from there, because the file was rotated or replaced: begin again without
  it. `serverMetrics` has none; its `truncated` asks for a longer prefix or a
  larger limit.
- `readLog` reads the newest lines, which the server keeps in memory. There the
  continuation leads to the lines written since, so there always is one: ask again
  later instead of waiting for the end. `truncated` means that older matching lines
  were left out and only a larger limit or narrower filters show them. A line can
  come twice, `seq` tells. `restarted` means that the server started anew.
- `source: 'file'` reads the log file of the settings from its end to its
  beginning. `file_change: 'rotated'` means that another file took the name
  meanwhile: begin again.
- `readAudit` writes an audit record itself. It returns no authentication codes
  and does not verify their chain. `damaged_files` and `unreadable_files` name
  what could not be read. `details` is a value of its own, typed `unknown`. When
  they are too large, `{ details_left_out_bytes }` says how many bytes were left
  out.
- `seq`, `offset`, `time_ns` and `ring_id` are `bigint`; counters are `number`,
  or `bigint` above 2^53. A `gauge` can be `Infinity` or `NaN`.
- All three may be repeated after a lost reply. Each has its own kind of reply,
  so use these methods, not `execute`. The builders `readLog`, `readAudit` and
  `serverMetrics` make the operation, which has to be the only one of a plain
  batch: `Batch.build()` and the client refuse it beside another operation, in a
  transaction, in a nested batch or loop, and in what a subscription delivers.

### Authentication keys

Manage a principal's Ed25519 authentication keys on `ShamirClient`:
`listAuthKeys`, `beginAuthKeyEnrollment`, `addAuthKey`, `revokeAuthKey`. The same
builders are available standalone (and on `admin`) as `listAuthKeys`,
`beginAuthKeyEnrollment`, `addAuthKey`, `revokeAuthKey`, plus
`buildAuthKeyEnrollmentTranscript` (also the client method
`authKeyEnrollmentTranscript`). Types: `AuthKeyView`,
`AuthKeysListed`, `AuthKeyEnrollmentChallenge`, `AuthKeyAdded`, and
`AuthKeyRevoked`; each reply has `user: string | null`, the stored account name
when supplied (slot 1, or slot 3 for the challenge). Missing slots in older
replies decode as `null`.
Request/option types `ListAuthKeysOp`, `BeginAuthKeyEnrollmentOp`,
`AddAuthKeyOp`, `RevokeAuthKeyOp`, `AuthKeyListOptions`,
`AuthKeyEnrollmentOptions`, `AuthKeyAddOptions`, `AuthKeyRevokeOptions`;
constants `MAX_AUTH_KEY_LABEL_BYTES`, `MAX_AUTH_KEY_KID_BYTES`,
`ED25519_PUBLIC_KEY_BYTES`, `ED25519_SIGNATURE_BYTES`.
Errors: `AuthKeyChannelError` / `AuthKeyProtocolError`.

```ts
const publicKeyBytes = new Uint8Array(32); // your Ed25519 public key
const challenge = await client.beginAuthKeyEnrollment(publicKeyBytes, 'laptop');
// Never sign the nonce alone: the transcript binds this server, the account,
// the key and the challenge.
const message = client.authKeyEnrollmentTranscript(publicKeyBytes, challenge);
const signatureBytes = sign(message); // Ed25519 with the new private key
const added = await client.addAuthKey(challenge.challenge_id, publicKeyBytes, signatureBytes);

const keys = await client.listAuthKeys({ forUser: 'alice' });
await client.revokeAuthKey('k-1');
```

Policy: credential administration is NEVER available over REST or an ordinary
browser-profile channel. The client methods refuse the browser-profile channel
(`WS + BINDING_MODE_TLS_NO_EXPORT` binding) with `AuthKeyChannelError`
(`code: 'auth_key_channel_forbidden'`) before sending anything; credential
administration is also refused over the REST transport client (`RestClient` has
no auth-key operations). The server
enforces the same policy, and a client that cannot determine its channel leaves
the refusal to the server.

Wire details: `public_key` / `signature` are `Uint8Array` bytes (never hex
strings); labels are capped at 128 UTF-8 bytes with no control characters; the client methods enforce length-checked Ed25519 key material (32-byte public
key, 64-byte signature) before sending. `AuthKeyView` is public material only: `kid`,
`algorithm: 'ed25519'`, `public_key`, `fingerprint`, `label`,
`created_at_ns: bigint`, `revoked_at_ns: bigint | null`,
`credential_version: bigint`.

---

## Interactive transactions

For multi-call (interactive) transactions where you need fine-grained control over begin/commit/rollback:

```ts
// Open a transaction scoped to a repo
const opened = await client.txBegin('my_app', 'main');
// opened.tx_handle (number | bigint), opened.snapshot_version (bigint), opened.isolation

// Execute a batch inside the open transaction
await client.txExecute('my_app', opened.tx_handle,
  Batch.create('ins').add('i', write.insert('items', [{ id: 'a', bal: 100 }])).build(),
);

// Commit: resolves only for a committed transaction; an aborted or
// indeterminate one rejects with ShamirDbError (`error.transaction`).
const info = await client.txCommit('my_app', opened.tx_handle);
// info.status === 'committed', info.commit_version (bigint)

// — or abort:
// await client.txRollback('my_app', opened.tx_handle);
```

**Refused batches:** if a refused `txExecute` had already staged writes, the
transaction can only be rolled back: further `txExecute` and `txCommit` reject
with `tx_rollback_only` (`clientAction: 'rollback_and_restart'`, not
retryable). `db.tx` rolls it back for you. A batch refused before it staged
anything leaves the transaction usable.

**Caveat:** a `txExecute` does not see its own uncommitted writes from a prior `txExecute`. Writes become visible only after `txCommit`. If you need read-your-writes, commit then read in a fresh query.

---

## Stored functions

```ts
import { call } from '@shamir/client';

await Batch.create('fn')
  .add('c', call('my_function', [42, 'hello']))
  .execute(client, 'my_app');
```

---

## User provisioning

`createScramUser` creates a user that can authenticate over the wire via SCRAM-Argon2id. Requires a superuser session:

```ts
const created = await client.createScramUser('bob', 'password', ['reader']);
created.name;    // 'bob'
created.user_id;  // Uint8Array(16)
```

The newly created user can immediately open a new connection:

```ts
const bobClient = await connect({
  host: '127.0.0.1',
  port: 13760,
  username: 'bob',
  password: 'password',
  tls: { rejectUnauthorized: false }, // loopback only
  trustedPin: client.trustedPin(), // the same server
});
await bobClient.close();
```

---

## Numeric executor (`@shamir/client/numeric`)

The names-in, names-out `execute` without this package's session, for a host
that owns the transport. The transport receives a numeric `BatchRequest` and
resolves a numeric `DbResponse`; field dictionaries are learned through it on
demand (ops 60/61).

The `@shamir/client/numeric` executor resolves unknown names used only by
reads as absent and never registers them, even when another operation in the
same batch writes. Names used by writes can still be registered as needed.

A push of `db.runLive` carries its data with field ids;
`subs.alias.nameData(event)` gives it with field names, as the Rust and Node
clients deliver it.

Every read and subscription declares its repository's dictionary: replies are
keyed by field ids, and the server refuses a missing or replaced dictionary with
`dictionary_mismatch` before anything runs. `ShamirClient` and the executor
declare the dictionaries they hold (those delivered at login and reconnect),
fetch a missing or replaced one and send the request once more; a scope table
you wrote into `batch.scopes` yourself is left as it is. A host that received
dictionaries at authorization seeds the executor with them
(`decodeDictionarySnapshots`, `DictionaryCache`).

```ts
import { createNumericExecutor } from '@shamir/client/numeric';

const numeric = createNumericExecutor({
  execute: (db, batchBytes) => myTransport(db, batchBytes), // Promise<Uint8Array>
});
const response = await numeric.execute('my_app', Batch.create('q').add('u', Query.from('users')).build());
```

`encodeReplRequest` / `decodeReplResponse` from the same entry cover the
replication pull frames. In the `events` bytes of a pull reply, an event carries
`dictionary`, the incarnation of the dictionary its record values are keyed by
(name them with no other one), and a change carries `incarnation`, which table of
that name was written. An older server sends neither.

---

## Without a connection: the named form for mcp-jack

A program that signs each request with [mcp-jack](https://www.npmjs.com/package/mcp-jack)
has no session and no dictionaries. It builds requests with the same builders;
`toNamedRequest` turns them into plain JSON with names, `fromNamedReply` turns
the answer into the values `ShamirClient` gives. Both are pure functions, for
Node and for the browser, and a bundler leaves them out where they are not used.
The form itself is described in
[`NAMED_FORM.md`](../../../query/shamir-query-named/NAMED_FORM.md).

mcp-jack has not been audited independently, and its listener is experimental
and off by default. This package does not depend on `mcp-jack`: install it
beside this one.

JACK session openings are limited to a fixed one-second window: 2 per second
per key and 50 per second per subnet.

```ts
import { readFileSync } from 'node:fs';
import { ClientUserKey, client as jack } from 'mcp-jack';
import {
  Batch, Query, ShamirDbError, filter, fromNamedReply, toNamedRequest, write,
  type NamedReply, type NamedRequest,
} from '@shamir/client';

const caller = jack.clientFromProfile(
  {
    url: 'http://db.example.com:7444/mcp', // `addr` of the listener
    aud: 'db.example.com',                 // its `audience`
    serverPublicKey,                       // printed by `shamir-server ... jack-public-key`
  },
  new ClientUserKey(readFileSync('login-key.seed')), // 32 bytes: a login key of a database user
  { encryption: 'required' },
);

/** The server has one tool, `request`. */
async function ask(request: NamedRequest): Promise<NamedReply> {
  return fromNamedReply(await caller.callTool('request', request), request);
}

// A query, a batch or one operation, with the database it runs on.
const reply = await ask(toNamedRequest(
  Query.from('users').where(filter.gte('age', 18)),
  { db: 'my_app' },
));
if (reply.kind === 'batch') {
  console.log(reply.response.results._.records); // a single operation has the alias `_`
}

const transfer = toNamedRequest(
  Batch.create()
    .add('from', write.update('accounts').where(filter.eq('id', 'a')).set({ balance: 60 }))
    .add('to', write.update('accounts').where(filter.eq('id', 'b')).set({ balance: 140 }))
    .transactional(),
  { db: 'my_app' },
);
const maxExecutionTimeSecs = 60; // use security.query_limits.max_execution_time_secs on the server
const wait = (seconds: number) => new Promise((resolve) => setTimeout(resolve, seconds * 1_000));

let unknown = false;
for (let attempt = 1; ; attempt += 1) {
  try {
    await ask(transfer);
    break;
  } catch (error) {
    if (error instanceof ShamirDbError) {
      if (error.outcome === 'applied') break;
      if (error.outcome === 'unknown') {
        unknown = true;
        break;
      }
      // A verified signed not_applied refusal proves nothing ran.
      if (!error.retryable || attempt === 5) throw error; // correct what `error.code` names
      await wait(Math.ceil((100 * 2 ** attempt) / 1_000));
      continue;
    }
    // Any unsigned answer/transport exception after sending a write is unknown,
    // including HTTP 503. Do not read or repeat immediately.
    unknown = true;
    break;
  }
}
if (unknown) {
  // After an uncertain write outcome, do not read or retry until 30 seconds for signature acceptance + 30 seconds for clock skew + `security.query_limits.max_execution_time_secs` + 30 seconds of margin have elapsed from signing (150 seconds with the default 60-second execution limit).
  await wait(30 + 30 + maxExecutionTimeSecs + 30);
  await compareBothAccounts(); // read affected data, then send only what is missing
}
```

The second argument of `fromNamedReply` is the request that was sent. An answer
does not say which `value` holds the results of a nested batch or of a loop and
which one a function returned. Without the request the receipts in such results
keep plain numbers: `commit_version` is `42` there and `42n` everywhere else.

### What to do after a refusal

`fromNamedReply` throws a refusal as `ShamirDbError`. Its `outcome` and
`retryable` are those of the answer, not derived from the code: the server knows
what the request was.

| `error.outcome` | What it left | What the program does next |
|---|---|---|
| `not_applied` | nothing | A verified signed answer proves the write did not apply. Retry the same request only when `retryable` is `true`; otherwise correct what `code` and `faults` name first. |
| `applied` | all of it; only a later step failed, such as showing the answer | Go on as after a success. Never send it again. |
| `unknown` | nothing, a part or all of it | After any unsigned answer to a write, including HTTP 503, do not read or repeat immediately. After an uncertain write outcome, do not read or retry until 30 seconds for signature acceptance + 30 seconds for clock skew + `security.query_limits.max_execution_time_secs` + 30 seconds of margin have elapsed from signing (150 seconds with the default 60-second execution limit). Then read changed data and send only what is missing. Prefer a safe idempotent write or `expected_version` where possible. |

- `error.faults` has the refused fields by name (`fields`), `error.reply` the
  whole answer: `fault`, `details`, and `request_id`, the number to look for in
  the audit log. A commit that did not happen has `error.transaction`.
- An exception of `callTool` is no answer. After a `DestinationRefusedError`
  nothing was sent. After any other one a write may have run: it is `unknown`.
  Every unsigned answer after a write, including HTTP 503, has the same meaning;
  its status and body do not prove that nothing ran. After an uncertain write outcome, do not read or retry until 30 seconds for signature acceptance +
  30 seconds for clock skew + `security.query_limits.max_execution_time_secs` + 30 seconds of margin have elapsed from signing (150 seconds with the default 60-second execution limit).
  Then reconcile the changed data and send only what is missing. Prefer a safe idempotent write or `expected_version`.
  A verified signed `not_applied` is distinct and proves no change; retry it only
  when `retryable` is `true`.
- A `NamedFormError` of `fromNamedReply` means that the answer cannot be read;
  the request has run. `isOutcomeUnknown(error)` is `true` for it, as for a
  refusal with the outcome `unknown`.

### Other requests

A batch needs `{ db }`; every other request names its database itself. Cursors,
point reads and login keys have their builders (`createCursor`, `fetchNext`,
`getRecord`, `listAuthKeys`), and `dbRequest` has the rest:

```ts
await ask(toNamedRequest(createCursor('my_app', Query.from('users'), 100)));

const opened = await ask(toNamedRequest(dbRequest.txBegin('my_app', 'main', 'serializable')));
if (opened.kind === 'tx_opened') {
  await ask(toNamedRequest(dbRequest.txExecute('my_app', opened.tx_handle, batch)));
  await ask(toNamedRequest(dbRequest.txCommit('my_app', opened.tx_handle)));
}
```

An open transaction lives 30 seconds without a call and a cursor 60. An agent
that thinks longer uses one transactional batch, and pages by key
(`Query.after`).

The listener does not carry subscriptions, exports, replication, a password
change and REST sessions. `ApplicationMigrationClient` needs a connection, too.

### Destructive operations

`dropTable`, `chmod`, `grantRole` and their like run only when they are
confirmed. Their builders ask for a signer: without a connection it is
`offlineSigner`, and it confirms nothing. The option `confirm` does, for every
such operation of the request; without it the server answers `hmac_required`.
`offlineSigner` is for the named form only: with a connection the client itself is
the signer, and an operation built with `offlineSigner` is refused with
`hmac_mismatch`.

```ts
const drop = ddl.dropTable(offlineSigner, 'my_app', 'main', 'old_table');
await ask(toNamedRequest(drop, { db: 'my_app', confirm: true }));
```

### Values

| In JavaScript | In the named form | Back |
|---|---|---|
| a safe integer, a fraction, a text, `null`, a boolean | itself | the same |
| `bigint` | a number up to 2^53, else `{"$i64": "..."}` or `{"$u64": "..."}` | `number` up to 2^53, else `bigint` |
| `Uint8Array` | `{"$bin": "..."}` | `Uint8Array` |
| `5.0`, `-0` | the integers `5` and `0`, as a client with a connection sends them: JavaScript has one kind of number | `5`, `0` |
| `float(5)`, `float(-0)`, `float(1e300)` | the float: `{"$f64": "5"}`, `{"$f64": "-0"}`, `{"$f64": "1e+300"}` | the number `5`, `-0`, `1e300` |
| a decimal | its text, `'0.10'` | the text |
| a field of a record left `undefined` | `null` | `null` |
| a map with one key such as `{ $i64: 'x' }` | `{"$map": {"$i64": "x"}}`, so it stays data | the map |
| a map such as `{ $fn: 'x' }` that no builder made, stored by `update` or `upsert` | `{"$map": {"$fn": "x"}}` | the map |

`float` works with a connection, too. A row that is read and written back has its
whole floats as integers: give them as `float(row.score)` where the column has to
stay a float. `float` takes a finite number and throws a `TypeError` for anything
else, so leave a `null` as it is. Call it last: a float that went through
`structuredClone`, `JSON` or a spread is an ordinary object `{ value: 5 }` and is
stored as one.

What the form cannot carry exactly throws a `NamedFormError`, and nothing is
sent:

- `NaN` and infinity, a `number` beyond 2^53 (pass a `bigint` for an integer,
  `float(n)` for a float), a stored integer beyond 64 bits;
- a `Date` or a `Set`, an object to compare with that no `filter.*` made;
- `undefined` where a value has to stand: to compare with, to bind, in the
  arguments of a call, in the key of a page or of an `upsert`, as a whole record;
- a new record (`insert`) with a field named `$ref`, `$fn`, `$query`, `$expr`,
  `$cond`, `$param` or `$event`, at any depth;
- a text or a name that was cut in the middle of a character, such as half of an
  emoji.

`error.place` is the path to it, written as the server writes one:
`$.batch.queries._.values[0].age`. References between operations, limits and
names are checked by the server.

In Node, `@shamir/client-node` exports both functions too, as `async` ones:
`await toNamedRequest(...)`, `await fromNamedReply(...)`. They take and refuse the
same values and throw the `ShamirDbError` of that package; the builders and
`float` come from `@shamir/client`.

---

## Architecture

The package has a platform-agnostic `core/` layer (types, client logic, builders) and two thin platform adapters (`platform/node.ts` → `ws` + `node:crypto`, `platform/browser.ts` → native `WebSocket` + `WebCrypto`; both take `WebTransport` from `platform/connect/webtransport/`). The entry points `index.ts` (Node) and `browser.ts` wire the shared `ShamirClient` to the appropriate platform. See [`TRANSPORT_SPEC.md`](./TRANSPORT_SPEC.md) for the wire protocol details.

---

## Testing

```bash
npm test
```

Runs [vitest](https://vitest.dev/) with the unit test suite. The live e2e test (`src/__tests__/engine/e2e.test.ts`) spawns a release `shamir-server` binary and is skipped automatically if the binary is absent. To run it:

```bash
cargo build --release -p shamir-server   # needs openssl on PATH
npm test
```
