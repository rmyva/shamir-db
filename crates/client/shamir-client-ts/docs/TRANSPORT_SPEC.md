# TS Client Transport Spec (T1 — extracted from protocol docs)

Browser-path: WS binary + msgpack, SCRAM-Argon2id v2 + mandatory session activation, binding_mode 0x02. No resumption tickets exist: sessions are re-established by `reconnect` (in-memory handle + holder proof) or by a fresh primary login.

## Dependencies (from CLIENT_BROWSER.md §2)
```
"argon2-browser": "^1.18.0",
"@noble/ed25519": "^2.1.0",
"@noble/ciphers": "^0.5.0",
"@msgpack/msgpack": "^3.0.0",
"ws": "^8.0.0"
```
(`ws` for Node; in browser use native WebSocket.)

## Connect
1. Open `wss://{host}:{port}/shamir/v1/browser` (binary mode).
2. Self-signed certs in e2e: `rejectUnauthorized: false` on the agent.

## Connect over WebTransport (`transport: 'webtransport'`)
1. Open a WebTransport session to `https://{host}:{port}/shamir/v1/browser` (HTTP/3, dedicated connection).
2. The client opens exactly one bidirectional stream. It carries `[u32_be length][payload]` frames, cut anywhere; a zero length is the peer's close marker.
3. `transport_kind` is `0x04` (QUIC), `binding_mode` `0x02`, exporter zeros, listener profile `quic`. The handshake and everything after it are as below.
4. A second stream, a unidirectional stream or a datagram is a protocol error.

## SCRAM Handshake (4 messages, all msgpack-binary)

### msg1: auth_init → server
`auth_init` is a POSITIONAL 4-element MessagePack array:
```
[ username_nfc, client_nonce(32), binding_mode, version ]
```
(binding_mode 0x02 for the browser profile, `version` = supported version).

### msg2: challenge ← server
```
{ "challenge": { "salt": bytes(16), "kdf": "argon2id", "memory_kb": u32, "time": u32, "parallelism": u32, "argon2_version": 0x13, "server_nonce": bytes(32) } }
```
Pre-validate: memory_kb≤262144, time≤8, parallelism≤8, argon2_version==0x13.

### msg3: client_proof → server
Derive:
```
salted_password = argon2id(password, salt, {memory_kb, time, parallelism})
client_key      = HMAC-SHA256(salted_password, "Client Key")
server_key      = HMAC-SHA256(salted_password, "Server Key")
stored_key      = SHA256(client_key)

auth_message    = canonical (see below)
client_signature = HMAC-SHA256(stored_key, auth_message)
client_proof     = XOR(client_key, client_signature)
```
Send: `{ "client_proof": client_proof(32) }`

### msg4: auth_ok | error ← server
`auth_ok` is an 11-slot positional array carrying (among others):
`server_signature(32)`, `server_pub_key(32)`, `identity_sig(64)`,
internal identity (32), `expires_at_ns`, server query version, and per-repo
dictionary snapshots. **No tickets are included** — the session becomes usable
only after the activation exchange below.
Verify: `HMAC-SHA256(server_key, auth_message) == server_signature`; then the
session layer verifies the Ed25519 `identity_sig` and the optional pin.

### canonical auth_message (byte-for-byte)
```
"SHAMIR-AUTH-v1"                          // 14 bytes ASCII
|| u16_be(byte_len(username_nfc))
|| username_nfc_bytes
|| client_nonce(32)
|| server_nonce(32)
|| salt(16)
|| u32_be(memory_kb)
|| u32_be(time)
|| u32_be(parallelism)
|| u8(argon2_version)                     // 0x13
|| u8(transport_kind)                     // 0x02 (ws), 0x04 (quic)
|| u8(binding_mode)                       // 0x02 (tls_no_export)
|| zeros(32)                              // tls_exporter_or_zeros (browser = zeros)
|| u8(1)                                  // supported_version
```

## Mandatory session activation (challenge → confirm → grant)

After a successful `auth_ok` — and before the request loop — the client MUST
run the activation exchange:

1. **Challenge** ← server: `[0x20, bin32 challenge, u64 expires_at_ns, bin32 session_identity]`.
   The client checks the session identity matches `auth_ok` and the expiry.
2. **Confirm** → server: `[0x21, bin32 challenge, bin32 mac]`. The holder key is
   derived as
   `HKDF-SHA256(ikm = SCRAM client_key, salt = sha256(auth_message), info = "SESSION_ACTIVATION_HOLDER_V1")`
   and the MAC is `HMAC-SHA256(holder_key, activation_transcript)` over a
   transcript binding the challenge, session identity, **audience**, optional
   **origin**, and the channel-binding profile. The client key and holder key
   buffers are wiped immediately after.
3. **Grant** ← server: `[0x22, session grant]` where the grant is
   `bin32 internal_identity, bin32 handle, u64 generation, bin32 generation_nonce,
   bin32 connection_nonce, u64 expires_at_ns, u8 server_query_version,
   [dictionary snapshots]`.

The **`audience`** option (default `'shamir-db'`, `SESSION_AUDIENCE`) and the
activation **`origin`** must match the server's `SessionSettings`
(`audience`, `origin`). `origin` is the browser web origin (default
`location.origin` in a browser, else `https://{host}`) and is present only for
`ws-browser` and `webtransport`; it is absent for the native/IPC transports. Identity-security failures (pin mismatch, invalid
`identity_sig`) throw `ServerIdentityChangedError` before activation;
activation mismatches throw `SessionAuthError`.

## Key login (`connectWithKey`): hello → challenge → proofs → grant

Primary login with an Ed25519 credential key:

1. **Hello** → server: username (UsernameCaseMapped form), `kid`, algorithm
   Ed25519, client nonce, audience, the client's ephemeral session signing
   public key, and the authority it dialled.
2. **Challenge** ← server: signed challenge (challenge id, server identity key,
   identity version, expiry, canonical authority, optional origin, binding
   profile, optional rotation chain `[previous_pub, transition_until_ns, rotation_proof]`).
   The client verifies the signature, expiry, canonical authority, origin,
   binding, and pin/identity BEFORE any signing. `trustedPin` is required. A pin
   mismatch always throws `ServerIdentityChangedError` (`presentedPin` = the new
   key's pin), also when a valid rotation chain is attached: as with password
   login, the caller decides.
3. **Proofs** → server: credential-key signature plus the ephemeral session-key
   signature over the verified challenge transcript.
4. **Grant** ← server: the same session grant as activation; the holder is an
   Ed25519 signer over the ephemeral session key.

`canonicalAuthority` defaults to `canonicalAuthorityFor(host, port)`
(`host:port`, IPv6 re-wrapped in brackets; the endpoint over local IPC) and
must be one of the server's `SessionSettings.canonical_authorities`.

## Session Frames (post-auth)

Every client request is ONE proof-carrying frame:
```
[ 4, bin(authenticated envelope), bin(holder proof) ]
```
The canonical authenticated envelope is a 7-element positional array:
```
[ bin32(handle_digest), u64(generation), bin32(connection_nonce),
  bin32(generation_nonce), u64(sequence), nil|u32(request_id), bin(body) ]
```
The holder proof (Ed25519 kind 1, or HMAC kind 2) signs the
`SESSION_REQUEST_V1` transcript over those fields, the direction byte, and
`sha256(authenticated_envelope_bytes)`. The sequence starts at 0 and is
claimed and signed/sent in actual write order (serialized chain).
Server frames:
```
[1, nil|u32 rid, bin res]     // response
[2, nil|u32 rid, str error]   // error
[3, push]                     // subscription push
```
The old role-0 request envelopes are gone.

## Reconnect (in-memory handle + holder proof)

`reconnect` / `reconnectLocal` re-establish a session from the in-memory
`reconnectState()` (handle, holder signer, server pin) of a live client. A call
without `trustedPin` is refused before anything is sent:

1. Reconnect request → server: handle, client nonce, audience, optional origin,
   binding profile, expected server identity version.
2. Fresh challenge ← server. The client verifies signature, the pin (and the
   expected identity key, if given), expiry, audience, binding mode, handle
   digest, nonce/echoes, Origin and listener profile BEFORE signing.
3. Holder proof → server; successor grant ← server. The generation increments
   by exactly one and the handle rotates to a new one.

Handle and holder live in memory only (never persisted/logged; redacted in
debug output). There is no separate session-rotation wire op — reconnect
rotates the generation. A lost handle/holder (process restart) or a
rejected/lost reconnect yields `ReconnectRequiredError`
(`.requiresPrimaryLogin === true`) — or `ServerIdentityChangedError` for
identity-security failures — and the caller must perform a primary login
(`connect` / `connectWithKey`); there is never an automatic fallback.

Admin HMAC (`hmacTagHex`) and the `changePassword` key are derived from the
internal identity (`sessionId()`), never the opaque handle.

### Ending a session

`logout()` ends the session on the server and erases its in-memory secrets;
`kickSessions(user, session?)` ends another user's sessions (superuser).
`close()` only closes the connection; the session stays resumable. A session
also ends with a password change, a
revoked authentication key, a change of the superuser or replicator flag, a
server restart, 15 idle minutes, or 8 hours after the primary login.

## REST transport (`RestClient`)

HTTPS REST per `TRANSPORT_HTTP.md`: one canonical authority, audience
`rest:<authority>`. `POST /shamir/v1/request` headers:

| Header | Value |
| --- | --- |
| `Authorization` | `ShamirSession <handle wire>` (`ss1.` + base64url) |
| `X-Shamir-Rest-Nonce` | unpadded base64url of exactly 32 bytes, one-use |
| `X-Shamir-Proof` | unpadded base64url of `kind ‖ proof` (holder proof) |
| `X-Shamir-Request-Id` | canonical decimal u32 |
| `Content-Type` | `application/msgpack` |

The `SESSION_REST_REQUEST_V1` proof transcript binds handle digest, generation,
generation nonce, request nonce, audience, authority, method, path, content
type, request id and `sha256(body)` — the exact transmitted body bytes are
hashed and covered (no re-encoding). The one-use nonce is checked locally
before sending (`RestNonceReuseError` on reuse). Any fetch failure/timeout or
lost reply after the send is `RestUnknownOutcomeError` (`.retryable === false`)
and is NEVER retried under the same or a fresh nonce. Non-200 maps to
`RestHttpError` (`.retryable` only for 408/429/503 with a known outcome; for a
write that takes the pinned server itself, since a proxy can answer these after
it forwarded the request). `ping()` is
`GET /shamir/v1/ping`. `RestClient` takes caller-supplied
`RestSessionMaterial` (handle/generation/generationNonce/audience/authority/
holder) and a one-use `requestNonce` per request.
`ShamirClient.openRestSession(authority)` obtains both over the connection
(`open_rest_session`, `issue_rest_nonces`) and returns a `RestSession`; in Node
it connects with TLS 1.3 to the pinned certificate and reports a failure before
sending as `RestNotSentError`.

## ConnectOptions (mirror napi index.d.ts)
```ts
interface ConnectOptions {
  host: string;
  port: number;
  username: string;
  password: string;
  trustedPin?: Uint8Array;        // SHA256(server_pub_key) pin
  audience?: string;              // default 'shamir-db'
  acceptNewHost?: boolean;        // trust-on-first-use, default false
  transport?: 'ws-browser' | 'webtransport' | 'tcp' | 'tcp-plain' | 'ws-native';
  webTransport?: { serverCertificateHashes?: { algorithm: 'sha-256'; value: Uint8Array }[]; implementation?: WebTransportConstructor };
  tls?: { rejectUnauthorized?: boolean; ca?: string | Uint8Array };
  origin?: string;                // browser profiles: Origin + activation transcript
  requestTimeoutMs?: number;      // default 35_000 (none for a long operation), 0 = none
  connectTimeoutMs?: number;      // default 10_000, 0 = none
  handshakeTimeoutMs?: number;    // whole login, default 30_000, 0 = none
}
```

Note: unlike the napi/Node client's historical gap, the TS client now
pins the server's Ed25519 identity in the shared session layer: every
handshake verifies `identity_sig`; first contact without `trustedPin` throws
`UnknownServerError` (carrying `presentedPin`) before any password-derived byte
unless `acceptNewHost: true`; the `SHA256(server_pub_key)` pin of a session is
exposed via `ShamirClient.trustedPin()` (pass it back as the `trustedPin`
option; see docs/README.md). Persisting the pin in browser storage is up to the
application.

## ShamirClient API
```ts
class ShamirClient {
  static connect(platform, opts: ConnectOptions): Promise<ShamirClient>;
  static connectWithKey(platform, opts: KeyLoginConnectOptions): Promise<ShamirClient>;
  static reconnect(platform, opts: ReconnectOptions): Promise<ShamirClient>;      // Node IPC: reconnectLocal
  execute(db: string, batch: object): Promise<object>;
  sessionId(): Uint8Array;          // internal identity (admin HMAC, changePassword)
  reconnectState(): ReconnectState; // { handle, holder, trustedPin, internalIdentity, normalizedUser }
  sessionHandle(): SessionHandle;   // in-memory only, redacted debug output
  holderSigner(): HolderSigner;     // in-memory only
  generation(): bigint;             // +1 per reconnect grant
  trustedPin(): Uint8Array;         // SHA256(server_pub_key)
  serverPubKeyPin(): Uint8Array;    // same fingerprint as trustedPin()
  changePassword(oldPassword, newPassword, activeKeys): Promise<void>; // closes the client
  close(): Promise<void>;
}
```
