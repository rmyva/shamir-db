# Transport: HTTPS REST (Numeric-Only)

Status: implemented for 0.1.0. The crate `crates/net/shamir-transport-http`
serves exactly two fixed HTTP/1.1 routes over TLS 1.3 and is **transport-only**:
the connection gate, session verification and operation dispatch are injected
via the `RestConnectionGate`, `RestSessionVerifier` and `RestDispatcher` traits.
The server wires them when `security.rest_listener.enabled` is `true` (§14).

## 1. Scope

| Route | Method | Auth | Result |
|---|---|---|---|
| `/shamir/v1/ping` | `GET` | none | `200 OK`, empty body |
| `/shamir/v1/request` | `POST` | session handle + proof + one-use nonce | `200 OK`, numeric msgpack reply |

- There is **no HTTP login**, no password login, no bearer token, no cookie,
  no credential-administration route, and no other route of any kind.
- REST-only sessions are acquired over an authenticated control connection
  (§10), for the one configured HTTPS authority, and live only while that
  connection is open.
- The REST audience is `rest:<authority>` (see §8). A stream-audience handle
  cannot be used on REST and vice versa.
- The `POST /shamir/v1/request` body is **unchanged numeric wire bytes**
  (msgpack); the transport never decodes DB bodies. Transactions, cursors,
  subscriptions, replication and credential administration are denied over
  REST with `403` (see §7) and are never dispatched.

## 2. TLS-Only Listener

`tls13_http_config(base)` builds, from the base `rustls::ServerConfig`
(reusing its crypto provider and certificate resolver):

- TLS **1.3 only** (`with_protocol_versions(&[TLS13])`),
- ALPN `http/1.1` only,
- `max_early_data_size = 0` (**no 0-RTT**).

`serve` always applies this config; there is no plain-HTTP mode. Plaintext
bytes sent to the port fail the TLS handshake and receive **no HTTP
response**.

One request per TLS connection: every response carries `Connection: close`.
No keep-alive, pipelining, HTTP/2, redirects, or compression. After writing
the response the server shuts down its write side and lingers at most
**500 ms** discarding up to **64 KiB** of still-inbound bytes, then closes
(so a still-uploading client can receive the response). Shutdown: §14.

## 3. Limits and Defaults (`RestLimits`)

| Limit | Default | Effect when exceeded |
|---|---|---|
| `max_head_bytes` | 8192 | `431` |
| `max_headers` | 64 | `431` |
| `max_body_bytes` | 16777216 (16 MiB) | `413`, before the body is read |
| `tls_handshake_timeout` | 5 s | connection closed silently |
| `head_timeout` | 5 s | `408` |
| `body_timeout` | 30 s | `408` |
| `write_timeout` | 30 s | — |
| `connection_drain_timeout` | 5 s | — |

A reply is not cut into frames and is not bounded by the 16 MiB of the stream
transports. Its bounds are `max_result_size` of the request and
`security.query_limits.max_result_size_bytes` of the server, 64 MiB by default,
which is also the most the Rust and TypeScript clients read.

Every accepted socket first passes the server's connection caps
(`security.connection.max_active_connections` and
`max_active_connections_per_ip`), which REST shares with the stream listeners.
A refused socket is closed before TLS.

The head is read **byte-bounded** (the limit is enforced per buffered byte,
with CRLF transition checks inline). The body is read to **exactly** the
declared `Content-Length`; the buffer grows only as bytes arrive, so a
declared size cannot pre-allocate. Bytes read past the head end (`leftover`)
are consumed first as body bytes.

`RestServerConfig::new(authority)` derives the audience from the authority
and fails with `RestConfigError::InvalidAuthority` for a non-canonical
authority; `with_limits` overrides the limits.

## 4. Route Resolution

`resolve_route(method, target)` over the fixed table:

- Target not starting with `/`, containing `?`, `#`, `%`, or any byte outside
  `0x21..=0x7e` → `400` (malformed target).
- Known path, wrong method → `405` with `Allow: GET` (ping) or `Allow: POST`
  (request).
- Unknown path → `404`.

`GET /shamir/v1/ping` additionally requires a single non-empty `Host` header
and rejects a declared non-zero `Content-Length` or any `Expect` header with
`400`; it does not read a body.

## 5. Request-Head Framing (`framing/head.rs`)

- HTTP/1.1 only; request line is exactly three single-space-separated tokens
  `METHOD SP target SP HTTP/1.1`; method is a non-empty RFC 7230 `tchar`
  token; target is non-empty printable ASCII; no tabs anywhere in the line.
- **CRLF line endings only.** A bare LF or a CR not followed by LF is
  malformed (checked both incrementally while reading and at parse time).
- No obs-fold: a header line starting with SP/TAB is malformed.
- Header names are `tchar`, lowercased for lookup; values are OWS-trimmed;
  control bytes `< 0x20` (except HTAB) and `0x7f` in a value are malformed.
- The head must end with `\r\n\r\n`; a closed stream before that is
  incomplete.
- `Host` must appear **exactly once** and be non-empty. Its value is **not**
  used as the proof authority — the configured canonical authority is always
  bound. Forwarded headers (`X-Forwarded-*` and similar) are ignored.
- `Transfer-Encoding` is rejected outright: fixed `Content-Length` only.
- Singleton headers, duplicated → malformed (`400`): `host`,
  `content-length`, `content-type`, `authorization`, `x-shamir-rest-nonce`,
  `x-shamir-proof`, `x-shamir-request-id`, `content-encoding`, `expect`.
- `Content-Length` is OWS-trimmed, then must be non-empty ASCII digits
  fitting `u64` (no signs, no internal whitespace; overflow is malformed).

Body framing (`framing/body.rs`): exactly the declared byte count is read
from the stream after the head; a short stream → `400`; deadline exceeded →
`408`. Bytes beyond `Content-Length` are **not** part of the request; the
connection is closed after the response.

## 6. `POST /shamir/v1/request` Header Contract

Checked in order; failures are generic (no error bodies).

| Header | Requirement | Failure |
|---|---|---|
| `Content-Length` | required | missing → `411` |
| `Content-Length` | declared value `<= max_body_bytes` | `413` before the body is read |
| `Content-Type` | required, UTF-8, exactly `application/msgpack` | else `415` |
| `Content-Encoding` | must be absent | `415` |
| `Expect` | must be absent | `400` |
| `Authorization` | `ShamirSession <handle>` | missing → `401`; malformed → `400` |
| `X-Shamir-Rest-Nonce` | unpadded base64url of 32 bytes | missing → `401`; malformed → `400` |
| `X-Shamir-Proof` | unpadded base64url of `kind ‖ proof` | missing → `401`; malformed → `400` |
| `X-Shamir-Request-Id` | canonical decimal `u32` | missing → `401`; malformed → `400` |

Canonical encodings are strict and re-encoded round-trip checked:

- `<handle>` is the canonical wire string `ss1.` + unpadded base64url of the
  32-byte handle (wrong prefix, padding, whitespace, wrong length, or
  non-canonical trailing bits rejected; extra spaces rejected).
- The nonce is unpadded base64url of exactly 32 bytes (server-generated
  nonces are non-zero).
- The proof is unpadded base64url of `kind_byte ‖ proof bytes`, where kind
  `1` = Ed25519 signature (64 bytes), kind `2` = HMAC-SHA256 tag (32 bytes);
  unknown kind, wrong length, or trailing bytes rejected.
- The request id is canonical decimal: no leading zeros (a lone `0` is fine),
  ASCII digits only, fits `u32`.

A duplicate security header is caught at head-parse time (§5) → `400`
before any verification. None of these checks apply to `ping`.

## 7. Admission, Verification and Dispatch

After framing and header checks the transport builds a `RestRequestHead`:

```text
handle            decoded SessionHandle (from Authorization)
nonce             decoded RestNonce
proof             decoded HolderProof
request_id        decoded u32
method            "POST" (as received)
path              "/shamir/v1/request" (as received)
authority         configured canonical authority
audience          derived "rest:<authority>"
content_type      "application/msgpack"
body_len          declared Content-Length
```

**Admission, before the body is read** (`RestSessionVerifier::admit`):

1. audience and authority are this listener's;
2. the handle is the REST handle of a live session family (a stream handle
   names another audience);
3. the family's control connection is open and its login still stands: account
   enabled and not quarantined, same credential epoch, login not invalidated;
   password login enabled for a password login, the key active for a key login;
4. the nonce is outstanding and is claimed: it serves one request at a time;
5. one of the family's in-flight slots (`503`).

Nothing is proven at this point, so admission neither counts as activity nor
spends the request rate. Without an outstanding nonce a request takes no slot.

**Verification, after the body** (`RestPendingRequest::verify`): the holder
proof over the transcript (§9) with the SHA-256 of the transmitted bytes, the
login again, the family's request rate (`429`), then the claimed nonce is
consumed and the generation is checked. Only then does the request restart the
session's idle time. A failed proof or a `429` frees the claim and does not burn
the nonce.

| Verifier outcome | Status |
|---|---|
| `RestVerifyError::Unauthorized` | `401` |
| `RestVerifyError::RateLimited` | `429` |
| `RestVerifyError::Capacity` / `Unavailable` | `503` |

Then `RestDispatcher::dispatch` receives the **unchanged** numeric body bytes
and runs them as the family's session: the same rights, rate limit and
in-flight slots as its stream connections. The in-flight slot and the response
byte reservation are held until the response is written.

| Dispatcher outcome | Status |
|---|---|
| reply | `200`, `Content-Type: application/msgpack` |
| `Unsupported(Transaction / Cursor / Subscription / Replication / CredentialAdministration)` | `403` |
| `InvalidRequest` | `400` |
| `Internal` | `500` |

Unsupported operations are never dispatched. A batch is walked at any depth:
subscriptions, replication operations, transaction and cursor cancellation,
user creation and removal and role grants refuse the whole request. Key
administration, superuser and replicator flags, password change, `Logout`,
`KickSessions` and the REST session requests themselves are credential
administration.

## 8. Audience and Authority

- Audience format: `rest:<authority>` (prefix `rest:`).
- Canonical authority: non-empty, only ASCII lowercase letters, ASCII digits,
  and `: . - [ ]` (this admits IPv6 literals such as `[::1]:443`).
- Empty, uppercase, or other characters → `RestServerConfig::new` fails with
  `RestConfigError::InvalidAuthority`.
- The proof binds the **configured** authority and derived audience; the
  client `Host` header is never trusted.
- A configured port of `0` stands for the port the listener bound.

## 9. Proof Transcript

Domain tag `SESSION_REST_REQUEST_V1 = "SHAMIR-SESSION-REST-REQUEST-v1"`,
proof version `1`. Every `bytes(x)` field is `u32_be(len(x)) ‖ x`:

```text
tag "SHAMIR-SESSION-REST-REQUEST-v1"
u8(1)                              proof version
bytes(handle_digest)               32 bytes
u64_be(generation)
bytes(generation_nonce)            32 bytes
bytes(request_nonce)               32 bytes
bytes(audience)                    "rest:<authority>"
bytes(authority)                   canonical lowercase authority
bytes(method)                      "POST"
bytes(path)                        "/shamir/v1/request"
bytes(content_type)                "application/msgpack"
u32_be(request_id)
bytes(body_sha256)                 SHA-256 of the exact body bytes
```

where `handle_digest = SHA-256("SHAMIR-SESSION-HANDLE-DIGEST-v1" ‖ handle_bytes)`
(32 bytes). The holder proves possession of the session key by an Ed25519
signature over this transcript (kind `1`) or an HMAC-SHA256 tag over it
(kind `2`).

Reference vectors: `crates/net/shamir-connect/test-vectors/rest_request_proof_v1.json`
and `.toml` (cases `ed25519_style_request_with_numeric_body` and
`ipv6_authority_max_request_id_empty_body`, with full `transcript_hex`,
`handle_wire`, `authorization_header`, `request_nonce_wire` and
`body_sha256_hex`).

## 10. The REST Session and One-Use Nonces

Both are obtained **only over the authenticated control connection**, never
over HTTP, with two wire requests (request ids 34 and 35, reply ids 33 and 34):

| Request | Reply |
|---|---|
| `OpenRestSession { authority }` | `RestSessionOpened { handle, generation, generation_nonce, certificate_sha256, expires_at_ns, query_version_min, query_version_max }` — the server always sends the two `query_version_*` members as plain `u8`, carrying the announced supported query-language major range; as additions to a success reply they are skipped by readers that ignore unknown members, and a client that finds them missing refuses the grant with `query_version_incompatible` before the first REST request (same negotiation as the session grant in SESSION_RESUMPTION.md §1.1: the client takes the highest common major at open time; a disjoint range fails with the same typed error) |
| `IssueRestNonces { count }` | `RestNoncesIssued { nonces, ttl_ms }` — `nonces` is `count × 32` bytes, concatenated |

Refusals: `not_supported` (no REST listener), `validation` (another authority,
no REST session, `count` outside 1..=32), `server_busy` (the family already has
32 outstanding nonces).

The REST session is a second handle of the connection's **session family**:

- audience `rest:<authority>`, bound to the family's current generation;
- the family's holder key, login time (so the same absolute expiry), rate
  limit, in-flight slots and revocation;
- it ends when the control connection closes, reconnects or rotates, on
  `Logout` and `KickSessions` (which also cancel its outstanding nonces), when
  the login is invalidated (password or key change, superuser or replicator
  change, disabled account), and when another `OpenRestSession` replaces it,
  which cancels the nonces too;
- the stream handle does not work on REST, and the REST handle does not work
  for reconnect, rotation or other stream operations.

`certificate_sha256` is the SHA-256 of the DER certificate the listener serves.
Clients pin it; a deployment that terminates TLS in front of the listener gives
the client its own trust instead.

Nonces (`RestNonceStore`):

- 32 unpredictable bytes, at most **32** outstanding per family, lifetime at
  most **30 seconds** (`nonce_ttl_ms`);
- bound to the REST handle digest, generation, generation nonce, audience and
  expiry, so a nonce of one generation is invalid for another;
- claimed at admission and consumed after the proof verifies, against the
  still-live generation: one successful use, one request in flight;
- expired nonces are pruned when more are issued.

## 11. Response Wire Format

```text
HTTP/1.1 <code> <reason>\r\n
Content-Type: application/msgpack\r\n
Content-Length: <len>\r\n
Cache-Control: no-store\r\n
X-Content-Type-Options: nosniff\r\n
Strict-Transport-Security: max-age=31536000\r\n
Connection: close\r\n
[Allow: <method>\r\n]           only on 405
\r\n
<body bytes>                    empty for all errors
```

Status table (complete):

| Status | Trigger |
|---|---|
| 200 | ping; dispatched numeric reply |
| 400 | malformed head/target; missing Host; ping with body/`Expect`; `Expect` on request; malformed auth/nonce/proof/request-id; short body; dispatcher `InvalidRequest` |
| 401 | missing auth header; verifier `Unauthorized` |
| 403 | dispatcher `Unsupported(...)` |
| 404 | unknown path |
| 405 | wrong method on known path (+ `Allow: GET` or `Allow: POST`) |
| 408 | head or body read timeout |
| 411 | missing `Content-Length` on request |
| 413 | declared body length > `max_body_bytes` |
| 415 | missing/wrong `Content-Type`, or any `Content-Encoding` |
| 429 | the session family's request rate |
| 431 | head byte limit or header count exceeded |
| 500 | clock unavailable (`UnixNanos::try_now` failure) or dispatcher `Internal` |
| 503 | verifier `Capacity` or `Unavailable` |

I/O failures before/while reading produce **no response** (connection closed).

## 12. Reply Contract and Lost Writes

- The server **never retries** a dispatched operation on behalf of the
  client, and the transport **never resends** a request.
- If the client loses the response (disconnect/timeout after sending), the
  outcome is **UNKNOWN**.
- Retrying under the **same nonce** is rejected (`401`: nonce already used).
- Retrying under a **fresh nonce** may apply the write a second time.
- One-use nonce replay exclusion is **not** business-level exactly-once
  delivery. Clients must not automatically retry non-idempotent requests.

## 13. Explicitly Out of Scope

- No HTTP authentication / login / enrollment / credential-administration
  routes; no bearer tokens, cookies, or URL credentials.
- No service or monitoring endpoints beyond `/shamir/v1/ping`; other
  service/monitoring endpoints live elsewhere and are unchanged.
- No transactions, cursors, subscriptions, or replication.
- No redirects, no compression / `Content-Encoding`, no keep-alive,
  pipelining, or HTTP/2, no response streaming.
- No CORS: a browser can call the listener only from a page whose origin is the
  REST authority itself (and trusts its certificate).
- No client-IP or forwarded-authority trust.
- No automatic retry by the server.

## 14. Configuration and Shutdown

```ktav
security: {
    rest_listener: {
        enabled: true
        addr: 0.0.0.0:7443
        authority: db.example.com:7443
        nonce_ttl_ms: 30000
    }
}
```

`addr` and `authority` are required when `enabled`; `nonce_ttl_ms` is optional
(1..=30000, default 30000). An incomplete or non-canonical section refuses
start-up with a configuration error. The listener serves the certificate of the
`tls` section. It is up before the stream listeners accept, so a control
connection can always open a REST session.

On shutdown the listener stops accepting, closes connections still sending a
request, and drains dispatched requests up to `connection_drain_timeout`; every
connection task is joined within the server's shutdown.

## 15. Clients

A lost reply to a sent request is an unknown outcome and is never retried (§12).

| Client | Open | Send |
|---|---|---|
| Rust `shamir-client` | `Client::open_rest_session(authority)` | `RestSession::{ping, request, execute}`; `prepare`/`send` |
| Node `shamir-client-node` | `client.openRestSession(authority, { caPem })` | `ping()`, `execute(db, request)` |
| TypeScript `shamir-client-ts` | `client.openRestSession(authority, options)` | `ping()`, `request(body)`, `execute(db, batch)` |
| Shell `shamir-server shell` | per command | `rest ping --authority <host:port>`, `rest count <db> <repo> <table> --authority <host:port>` |

## 16. Source Map

- Transport: `crates/net/shamir-transport-http/src/` — `lib.rs`, `config.rs`,
  `dispatch.rs`, `route.rs`, `server.rs`, `framing/head.rs`, `framing/body.rs`.
- Session family and nonces: `crates/net/shamir-connect/src/server/state/` —
  `family/rest.rs`, and `rest_nonce/` (`layout.rs`, `audience.rs`, `nonce.rs`,
  `store.rs`, `transcript.rs`).
- Server: `crates/server/shamir-server/src/engine/server/server_launcher/http/`.
- Tests: `crates/net/shamir-transport-http/src/tests/`,
  `crates/net/shamir-connect/src/server/state/rest_nonce/tests/`,
  `crates/devtools/shamir-e2e/tests/matrix/ops/rest/`.
- Related: session handle wire format (`ss1.` prefix, handle digest domain
  tag) in `crates/net/shamir-connect/src/common/model/session/handle.rs`.
