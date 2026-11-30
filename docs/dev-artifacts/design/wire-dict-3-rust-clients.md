# WIRE-DICT-3: Rust clients, server shell and napi — the switch to the numeric form (#2029, design)

Status: design only, 2026-11-30. No code, test, snapshot or other document is changed by this
document; no build or test was run for it. The design of record is
`docs/dev-artifacts/design/wire-keyword-dictionary.md` (section 3.6 selector/rollout, section H/I
package-2 rulings; part I is binding). Codec: `wire_encode`/`wire_decode` install the default-off
thread-local wire mode together with the `IndexedKeys` adapter / `StrictIds` wrapper exactly once
(`crates/query/shamir-query-types/src/wire/codec/entry.rs:15-61`).

**Reconciliation (orchestrator, 2026-11-30).** The sibling document `wire-dict-2-decode-points.md` (branch `wire-dict-2-points`) was written after this one was started and recommends exactly the selector assumed below: per complete DB body the root is sniffed (named root, or one `{unsigned id: payload}` entry), the REST request header `X-Shamir-Body-Codec` serves only the bodyless GET `/shamir/v1/ping` and pre-body replies, no handshake field is added and `auth_init.version` is not reused. Open question 1 and owner question 1 of section 7 are therefore reconciled on the document level; the owner still confirms the selector once for all documents. The header plumbing and `encode_reply` belong to round R1 of `wire-dict-2-reply-boundary.md`; client rounds here consume them.

**Selector-source status.** `docs/dev-artifacts/design/wire-dict-2-decode-points.md` (branch
`wire-dict-2-points`) is NOT present in this worktree (checked the design directory; only the
step-3/4/5/7 grammar documents are here). Its per-transport selector agreement is therefore an
OPEN QUESTION (§7). The selector text below is a clearly labeled ASSUMPTION taken only from the
already-committed dictionary §3.6; it must be reconciled with the sibling before implementation:
per complete DB body the codec is sniffed from the root (nonempty all-string-key map = named;
exactly one `{variant_index: payload}` entry = numeric; root unit variant = `{index: nil}`);
only bodyless REST requests and pre-body REST replies read the request header
`X-Shamir-Body-Codec`; there is no fallback and no retry under the other codec.

Every code citation below was opened during this session. MessagePack byte shapes are NOT
asserted anywhere except as pointers to the generated-vector plan of §5; no hand-derived byte
vector is claimed as observed.

## 1. Inventory of production serialize/decode sites

Only sites that serialize a DB request or decode a DB reply/push, plus the server producers that
answer them, are listed. Grouped by transport and handshake. "DB body" means the complete inner
`DbRequest`/`DbResponse` payload; envelope, handshake, persistence and FFI encodings are called
out as distinct and mostly UNCHANGED. Production files only; test files are excluded (their
migration is a separate item per dictionary §3.9 "fake-wire fixtures").

### 1.1 Rust client — `crates/client/shamir-client`

Multiplexed full-secure session (TCP/TLS, native WSS and local IPC all run this one path; there
is no QUIC anywhere in the client/server trees — checked by search):

| # | Site | Enclosing function | Method | Kind |
|---|---|---|---|---|
| C1 | `crates/client/shamir-client/src/client/api/request.rs:52-57` | `encode_named_into` | `rmp_serde::encode::write_named` | shared encoder helper (body AND envelope callers) |
| C2 | `crates/client/shamir-client/src/client/api/request.rs:546` | `roundtrip` (declared :484) | via `encode_named_into` | **DB request body** |
| C3 | `crates/client/shamir-client/src/client/api/request.rs:556-562` | `roundtrip` | via `encode_named_into` (`RequestEnvelopeRef`) | outer mux envelope (`sid`/`rid`/`req`) — codec-neutral, framing stays stable |
| C4 | `crates/client/shamir-client/src/client/api/request.rs:670` | `roundtrip` (error-drain branch) | `rmp_serde::from_slice::<DbResponse>` | **DB reply body** |
| C5 | `crates/client/shamir-client/src/client/api/request.rs:683` | `roundtrip` | `rmp_serde::from_slice::<DbResponse>` | **DB reply body** |
| C6 | `crates/client/shamir-client/src/client/session/mux/reader.rs:63-66` | `decode_frame` | `Deserializer::new` + `IncomingEnvelope::deserialize` | outer demux envelope (`rid`/`res`/`error`/`push`) — named, stays; the `res` bytes are handed to C4/C5 |
| C7 | `crates/client/shamir-client/src/client/session/mux/reader.rs:191-203` | `reader_task` | dispatch over `decode_frame` result | routes Response/Error vs Push; envelope layer unchanged |

Token REST (bearer HTTP, `POST /shamir/v1/request`):

| # | Site | Enclosing function | Method | Kind |
|---|---|---|---|---|
| C8 | `crates/client/shamir-client/src/client/session/token/http_client.rs:100-108` | `request` (call at :103) | `rmp_serde::encode::write_named` | **DB request body** (HTTP, `application/msgpack`) |
| C9 | `crates/client/shamir-client/src/client/transport/token/status.rs:26-38` | `map_reply` (call at :35) | `rmp_serde::from_slice::<DbResponse>` | **DB reply body** (HTTP 200) |
| C10 | `crates/client/shamir-client/src/client/transport/token/status.rs:86-91` | `decode_db_error` (call at :87) | `rmp_serde::from_slice::<DbResponse>` | **DB reply body** on 400/403 (`DbResponse::Error`) |
| C11 | `crates/client/shamir-client/src/client/transport/token/status.rs:63-66` | `map_login_failure` (call at :64) | `from_slice::<LoginErrorBody>` | login failure body of the LOGIN handshake — not a DB body, unchanged |

Token WS and full SCRAM converge on C2/C4/C5 after auth; the token-WS client session uses the
same mux (`client/session/mux`).

Handshake encodings (independent of the body codec — dictionary §3.6; UNCHANGED by this task):

- SCRAM client frames: `crates/client/shamir-client/src/client/handshake/scram.rs:71` (`to_vec`
  `WireAuthInit`, `run_scram`), :79 (`from_slice` `WireChallenge`), :129 (`to_vec` proof),
  :137 (`from_slice` `WireAuthOk`). Compact `to_vec`, already positional.
- Resume frames: `crates/client/shamir-client/src/client/handshake/resume.rs:60` (`to_vec`
  `WireResumeProofInit`, `resume_wire_exchange`), :66/:84 (`from_slice` proof-ok / `WireResumeOk`),
  :185 (`from_slice` `WireResumeOk`, `resume_wire_exchange_unbound`);
  `crates/client/shamir-client/src/interner_cache/resume/security.rs:36-41`
  (`serialize_resume`, `rmp_serde::encode::write` — compact).
- Token login handshake: `crates/client/shamir-client/src/client/handshake/token/login_wire.rs:68-80`
  (`decode_strict`, `Deserializer::from_read_ref`), :234-251 (`encode_begin`,
  `to_vec_named`, carries the login `protocol_version`), :260-269 (`encode_finish`,
  `to_vec_named`); binding decode `crates/client/shamir-client/src/client/handshake/token/bearer.rs:59-67`
  (`decode_binding`, `Deserializer::new`). These carry the LOGIN protocol version, not the body
  codec; unchanged.

In-process QueryValue→DTO re-encode bridges inside the client (these consume an already-decoded
`BatchResponse`; they are NOT network wire sites, but each is a reader that must change when its
producer becomes typed — §4):

- `crates/client/shamir-client/src/client/session/mux/export.rs:166-197` `export_receipt`
  (`to_vec_named` :193, `from_slice` :195).
- `crates/client/shamir-client/src/receipts/schema_migration/status.rs:211-232` `admin_record`
  (`to_vec_named` :228, `from_slice` :230).
- `crates/query/shamir-query-types/src/admin/types/changes_since_response/response.rs:55-58`
  `ChangesSinceResponse::from_query_value` (`to_vec_named`/`from_slice`), called from
  `crates/client/shamir-client/src/receipts/client_ops.rs:198-215` `decode_changes_since`.
- `crates/client/shamir-client/src/receipts/nested_receipt.rs:107-109` (local receipt round-trip,
  local format, stays named).

Data plane (UNCHANGED, kept distinct): `crates/client/shamir-client/src/interner_cache/ops.rs:719-729`
`try_deintern_map` (`Deserializer::new`, decodes id-keyed record rows — user data). Record data,
alias keys and `QueryValue` values stay strings/ints.

### 1.2 Server shell — `crates/server/shamir-server/shell/`

The shell has ZERO direct `rmp_serde` calls in production code (searched the whole shell tree;
only `shell/tests/commands/state_projection_tests.rs:428-443` uses `to_vec_named`/`from_slice` in
tests). The shell connects through the `shamir-client` SDK and inherits C1-C11:

- SCRAM/TLS/WSS/IPC dispatch: `crates/server/shamir-server/shell/connect/scram.rs:160-168`
  (`Connection::authenticate`), :175-219 `connect_network` (`Client::connect` :214 /
  `Client::connect_ws` :212), :225-239 `connect_ipc` (`Client::connect_local` :236).
- Token dispatch: `crates/server/shamir-server/shell/connect/token.rs:322-358` `prepare_token`,
  :364-428 `connect` (token WSS :402, token REST :419), and the request fan-out
  `execute` :125-135, `start_export` :211-219, `export_status` :222-227, `cancel_export`
  :232-239 — every call goes to a `SessionClient` wrapper over the SDK clients.

Consequence: the shell's switch is entirely "rebuild against the migrated SDK". Its printed/JSON
output stays named (dictionary §3.8); its QueryValue projections in
`shell/commands/jobs.rs` / `shell/commands/state.rs` are display-side readers (§4) and stay
named even when the wire is numeric.

### 1.3 `shamir-sync` (token WS entry + connection framing)

| # | Site | Enclosing function | Method | Kind |
|---|---|---|---|---|
| S1 | `crates/server/shamir-sync/src/sync/connection/token_ws/token_loop.rs:51-58` | `encode_prereserved` | `rmp_serde::encode::write_named` | outer reply envelope (`ErrorReply{rid,error}`) with 4-byte length prefix — codec-neutral |
| S2 | `crates/server/shamir-sync/src/sync/connection/token_ws/token_loop.rs:70-76` | `denied_body` | `to_vec_named::<DbResponse::Error>` | **DB reply body** (policy denial; mirrors the sniffed request codec per dictionary §3.6) |
| S3 | `crates/server/shamir-sync/src/sync/connection/token_ws/token_loop.rs:350` | token WS read loop | `rmp_serde::from_slice::<DbRequest>` | **DB request body** — one of the three strict-dispatch sites of dictionary §3.6 |
| S4 | `crates/server/shamir-sync/src/sync/connection/request_loop.rs:66-74` | `encode_prereserved` | `write_named` | outer reply envelope for native/IPC replies (length prefix + payload); codec-neutral |
| S5 | `crates/server/shamir-sync/src/sync/connection/handshake.rs:165,266,302,670` | `run_handshake` | `from_slice` `AuthInit` / `to_vec` `Challenge` / `from_slice` `ClientProof` / `to_vec` `AuthOk` | SCRAM handshake — unchanged (compact `to_vec`) |
| S6 | `crates/server/shamir-sync/src/sync/connection/handshake.rs:797,827` | `handle_connection` | `from_slice::<ResumeProofInit>` / `from_slice::<ResumeInit>` | resume preamble sniff — unchanged |
| S7 | `crates/server/shamir-sync/src/sync/connection/session/scram/resume.rs:37,112,141` | resume exchange | `from_slice` / `to_vec` `ResumeOkWire`/`ResumeOk` | resume handshake — unchanged |
| S8 | `crates/server/shamir-sync/src/sync/replication/follower_loop/loop_body.rs:591` | follower loop | `from_slice::<Vec<ReplicatedEvent>>` | replication events blob — own versioned encoder, stays (dictionary §3.4 last row) |
| S9 | `crates/server/shamir-sync/src/sync/replication/transport/in_process.rs:283` | in-process pull transport | `to_vec_named(&jr.0)` | replication events blob — stays |
| S10 | `crates/server/shamir-sync/src/sync/durability/backup/restore/wire_registry.rs:73` | restore registry | `from_slice::<StagedWireTablesSnapshot>` | backup restore persistence — stays |

### 1.4 napi binding — `crates/client/shamir-client-node`

The FFI edge (JavaScript Buffer ⇄ Rust) is named MessagePack BY DECISION (dictionary §2/§3.9) and
stays named. The network leg inside these calls goes through the core Rust client, so the
network bodies become numeric through C1-C11 with no napi-specific change:

| # | Site | Enclosing function | Method | Kind |
|---|---|---|---|---|
| N1 | `crates/client/shamir-client-node/src/client.rs:347` | `execute` (napi) | `from_slice::<BatchRequest>` | **FFI inbound** — named, stays |
| N2 | `crates/client/shamir-client-node/src/client.rs:377` | `repl` (napi) | `from_slice::<ReplRequest>` | **FFI inbound** — named, stays |
| N3 | `crates/client/shamir-client-node/src/client.rs:463` | `set_replicator` (napi) | `to_vec_named::<DbResponse>` | **FFI outbound** synthetic reply — named, stays |
| N4 | `crates/client/shamir-client-node/src/lib.rs:155-158` | `encode_buffer` | `to_vec_named` | **FFI outbound** (`BatchResponse`, views) — named, stays |
| N5 | `crates/client/shamir-client-node/src/lib.rs:202-206` | `encode_db_error` | `to_vec_named` | **FFI outbound** error — named, stays |
| N6 | `crates/client/shamir-client-node/src/token/http_client.rs:122` | `execute` (token napi) | `from_slice::<BatchRequest>` | **FFI inbound** to the token REST client — named, stays |

### 1.5 Server producers answering these clients (`shamir-server`)

The client-facing decode/encode side of the server (owned by tasks #2063/#2064, listed here
because they are the counterparts the clients mirror):

- Native handler: `crates/server/shamir-server/src/engine/db_handler/handler/core.rs:565`
  (`from_slice::<DbRequest>` — strict-dispatch site #1), :573 and :616
  (`to_vec_named::<DbResponse>` — reply encode), :841 (`encode_error`).
- Bearer REST: `crates/server/shamir-server-security/src/security/perimeter/http_rest/executor.rs:238`
  (`from_slice::<DbRequest>` — strict-dispatch site #3), :214 (`to_vec_named::<DbResponse>`).
- Token WS: S2/S3 above (strict-dispatch site #2 in `token_loop.rs`).
- Pushes: `crates/server/shamir-server/src/engine/subscriptions/flow/reactive.rs:87,:91,:173,:177`
  (`to_vec_named::<BatchResponse>` and `to_vec_named::<QueryValue::Map>` — push payload; must use
  the codec captured from the subscribing request, dictionary §3.4);
  `.../subscriptions/flow/push.rs:122,:148,:188,:215` (`to_vec_named` push/slow-consumer/control
  envelopes — outer push demux format stays stable during the rollout);
  `.../subscriptions/core/bridge.rs:467,:562,:620,:682` (`to_vec_named` envelope / record data /
  ready / closed frames; :562 encodes record `obj` — data plane);
  `.../subscriptions/core/payload.rs:33,:42,:58,:66` (`from_slice`/`to_vec_named` on the record
  KEY `QueryValue` — data plane, unchanged).
- Export receipt projection (server side of §4 readers):
  `crates/server/shamir-server/src/engine/db_handler/repo_admin/support/export_gate.rs:198-212`
  (named DTO→QueryValue round-trip).

## 2. The switch, per site

Selector assumption (labeled; reconcile with the absent `wire-dict-2-decode-points.md`, §7):
clients send numeric and never sniff; the server sniffs per complete DB body and mirrors the
codec of the request. For bodyless REST the client sets `X-Shamir-Body-Codec: numeric` while dual
mode exists (dictionary §3.6). No silent fallback anywhere: a refusal is surfaced as a typed
error and is never retried under the named codec.

| Site | Switch | Notes |
|---|---|---|
| C1 | add `wire_encode_into`-style sibling next to `encode_named_into`, calling `wire_encode` (or a streaming `write`-based entry added to `wire/codec/entry.rs`); the envelope call at :561 keeps the named helper | the adapter is installed exactly once at the wire entry (rule I-1 of dictionary part I); do NOT wrap `IndexedKeys` at the call site |
| C2 | encode the DB request body with the numeric entry (`wire_encode`) | both TCP/WS and IPC share this; the 4-byte length prefix at :563-564 is framing and unchanged |
| C3 | NO CHANGE — named envelope | `RequestEnvelopeRef` is outer framing (`sid`/`rid`); changing it would break the demux |
| C4, C5 | decode the reply body with `wire_decode::<DbResponse>` | the server mirrors the request codec (dictionary §3.6), so a numeric client only ever receives numeric replies on this path; a named root after the flip is the server's typed refusal, decoded as a typed error, never retried |
| C6, C7 | NO CHANGE — named demux envelope | per dictionary §3.4 push row: "the outer push demux format stays stable during the rollout" |
| C8 | numeric encode of the DB body + header `X-Shamir-Body-Codec: numeric` (bodyless REST selector) | transport plumbing in `client/transport/token` passes the header through |
| C9, C10 | `wire_decode::<DbResponse>`; on the 400 numeric typed refusal surface `ClientError::Db` | C10's `decode_db_error` must decode the numeric form too; if the body is named after the flip it IS the refusal payload in numeric form per §3.6 |
| C11 | NO CHANGE | login handshake error body |
| SCRAM/resume/login handshake sites | NO CHANGE | body codec is independent of the SCRAM handshake version (dictionary §3.6); `login_wire.rs:240` `PROTOCOL_VERSION` is the LOGIN handshake version and is not bumped by this task |
| export/admin_record/from_query_value bridges | replaced by the typed boundary of package-2 step 7 (§4); until then they keep `to_vec_named` on the in-process `QueryValue` | never `wire_encode` a `QueryValue` map: `IndexedKeys` leaves map keys unchanged, so it would silently re-emit string keys (step-7 doc §5 last paragraph) |
| interner data-plane decode | NO CHANGE | user data |
| Shell | none in the shell tree; rebuild against migrated SDK; shell CI must run the SCRAM-TCP, IPC, token-WSS and token-REST connection suites | shell goldens and JSON output stay named |
| S1 | NO CHANGE | envelope |
| S2 | `denied_body` encodes `DbResponse::Error` with the codec mirrored from the sniffed request (dictionary §3.6 token-WS ruling); in dual mode it may stay named for named requests | server-side; coordinated with #2064 but the function lives in `shamir-sync`, so this task's plan names it |
| S3 | strict dispatch: named decoder for named roots, `wire_decode` for numeric roots (site #2 of the three) | lands BEFORE any client sends numeric bytes (dictionary §3.6) |
| S4 | NO CHANGE | envelope |
| S5-S7 | NO CHANGE | handshakes |
| S8, S9 | NO CHANGE | replication event blob keeps its own versioned encoder |
| S10 | NO CHANGE | backup persistence |
| N1-N6 | NO CHANGE | FFI boundary stays named by decision; only the underlying core client changes |

Version effects: NO protocol-version, SCRAM-handshake-version, login `protocol_version` or
`query_version` change. `query_version` stays the query-language version (dictionary §3.6 last
line); the body codec is self-identifying per body, which is why no version field moves.

Rollout compatibility, both ways:

- New numeric client against old (dual-mode) server: works — the server sniffs the numeric root
  on all three entry points and mirrors (dictionary §3.6 dual mode). This is why S3 and the
  REST/native dispatches must land before any client ships numeric (rule: "Strict dispatch lands
  at all three existing decode sites before any client sends numeric bytes").
- Old named client against new server: during dual mode unchanged; after named removal the old
  client receives a numeric-encoded typed refusal (native/WS) or HTTP 400 with a numeric body
  (REST) — its behavior is asserted as observed, not assumed (dictionary §3.6).
- Client action on refusal: map the typed refusal to the existing `ClientError::Db` /
  `ClientError::Http` path and STOP. No retry under the other codec, no "last good codec",
  no automatic downgrade (dictionary §3.6: "NEVER retried under the other codec").

## 3. Cartesian matrix: handshake × transport × client surface

States: `named` = today's `to_vec_named`/`from_slice`; `numeric` = after this task (server
mirrors). Gap cells name an owner task.

| Handshake | Transport | Rust client | Shell | napi | TypeScript |
|---|---|---|---|---|---|
| full SCRAM | TLS TCP | named → numeric (C2/C4/C5) | named → numeric via SDK (scram.rs:175-219) | named FFI → numeric network (N1-N4 over core) | named → numeric — GAP, owner #2030 |
| full SCRAM | native WSS | named → numeric (same mux path) | named → numeric (scram.rs:212) | named FFI → numeric network (`connect_ws` client.rs:176) | named → numeric — GAP, owner #2030 |
| full SCRAM | IPC/Unix socket | named → numeric (same mux path) | named → numeric (scram.rs:225-239) | named FFI → numeric network (`connect_local` client.rs:194) | n/a today — GAP: no TS IPC transport; owner: #2030 (decide n/a vs add) |
| resume | TLS TCP / WSS / IPC | handshake unchanged (`resume.rs:60-84`) + numeric bodies after resume | via SDK, same | via SDK, same (`resume`/`resume_ws`/`resume_local` client.rs:203-256) | GAP, owner #2030 |
| token WS | WSS/WS | named → numeric (token WS session rides the mux + token handshake unchanged) | named → numeric (token.rs:402) | named FFI → numeric network (`connect_token_ws` client.rs:265) | GAP, owner #2030 |
| token REST | HTTP | named → numeric + selector header (C8/C9/C10) | named → numeric (token.rs:419) | named FFI → numeric network (token/http_client.rs:122) | GAP, owner #2030 |
| (pushes, all sessions) | underlying transport | numeric payload decode per §4 push reader | via SDK | via SDK | GAP, owner #2030; push-envelope conversion is step 6 / task 2029 server side (dictionary part I-3) |

No cell is "impossible"; every gap is the TypeScript codec task or an explicit n/a decision.
The napi FFI cells stay named deliberately and are NOT gaps (dictionary §2).

## 4. Reply side

### 4.1 The 16 step-7 types and their readers

Source: `docs/dev-artifacts/design/wire-dict-2-step-7-reply-dtos.md` (present in this worktree;
its §6 rounds and §4 surface matrix are the authority). The Rust-client readers are the client
side of this task; the producers live in `shamir-db`/`shamir-server` (step-7 doc §6, "Exact
caller ownership by crate").

| Type | Current client reader | Required change |
|---|---|---|
| `ExportPhase`, `ExportFailure`, `ExportStartReceipt`, `ExportStatusReceipt`, `ExportCancelReceipt` | `client/session/mux/export.rs:166-197` `export_receipt` (QueryValue→`to_vec_named`→DTO) | after the typed boundary replaces `export_gate.rs:198-212`, decode the typed record node via `wire_decode`; keep the fail-closed single-alias/single-record checks (:170-192) |
| `ChangesSinceResponse`, `ChangesSinceEvent`, `ChangesSinceRecordChange`, `ChangeOpKind` | `receipts/client_ops.rs:198-215` → `from_query_value` (`response.rs:55-58`) | same typed-boundary switch; per-type oracles per step-7 §6 round 2 |
| `SchemaMigrationApplyResult`, `SchemaMigrationPlanResult`, `SchemaMigrationPlannedOperation`, `SchemaMigrationStatusResult`, `SchemaMigrationInFlight`, `SchemaMigrationAppliedEntry` | `receipts/schema_migration/{apply.rs,plan.rs,status.rs}` via `admin_record` (`status.rs:211-232`) | same; `in_flight`/`applied` raw-presence checks (`status.rs:161-175`) move onto the typed DTO or stay on the named leftover map — owner question §7 |
| `SeedRepositoryStatus` | NO client reader found (step-7 §2: producer itself unverified) | stay pending; do not encode until producer/reader ownership is settled (step-7 §6 round 3) |

### 4.2 Readers extracting protocol-owned `QueryValue` fields by string (all current occurrences in the client, opened)

These break the moment the producer behind them changes shape; they must each be converted or
explicitly kept on a named leftover. Data-plane QueryValue maps (record fields, user aliases) are
NOT in this list and must never be numeric.

| Reader | Extracts | Status |
|---|---|---|
| `crates/client/shamir-client/src/receipts/schema_migration/status.rs:161-162` | `in_flight`, `in_doubt_reason` from the status record map | protocol-owned (server projection `schema_migration.rs:85-128`, incl. the non-DTO `in_doubt_reason`) |
| `crates/client/shamir-client/src/receipts/schema_migration/status.rs:174-175` | presence checks of `fence_generation` / `applied` | protocol-owned |
| `crates/client/shamir-client/src/receipts/extract.rs:113` | `receipt` key of a result map | protocol-owned receipt slot; the exact producer mapping was NOT opened — do not assert which op fills it (open question §7) |
| `crates/client/shamir-client/src/receipts/extract.rs:133` | `value` key | same caveat as above |
| `crates/client/shamir-client/src/interner_cache/ops.rs:86-105` | `epoch`, `entries`, `mappings` of the interner dump/touch admin payload | server-produced protocol payload riding `QueryValue` (distinct from user data); conversion owner: the interner admin op, not yet assigned — owner question §7 |

Shell display-side string projections (`shell/commands/jobs.rs` phase/failure mapping,
`shell/commands/state.rs:373-427` subscription rows) read the client-facing types after the SDK
decoded them; they are display, stay named, and are covered by the step-7 doc §4 shell row.
The TS string-key readers (`client/shamir-client-ts/src/core/receipts/changes-since.ts` and the
migration decoders) are #2030's inventory, not re-listed here.

### 4.3 Push reply path

The Rust client push reader is `mux/reader.rs:63-87` (envelope) plus the per-key routing at
:191-203; the reactive `BatchResponse` payload inside `PushEnvelope.data` is decoded by the
subscription registry (client side of `subscriptions/core/bridge.rs`). Change: the payload bytes
become numeric when the subscribing request was numeric (codec captured before the bridge task is
spawned, dictionary §3.4); the client decodes the payload with `wire_decode` under the codec
captured for that subscription. The envelope (`push`/`sub`/`seq`/`gap_at` keys) stays named.
The reactive e2e must assert that the nested response DECODES, not only that an event arrived
(dictionary §3.9).

## 5. Test plan

1. **Authoritative generation source.** All shared vectors are generated from the effective-id
   snapshot `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` plus the codec
   contract pinned by package-2 step 6/7 — never hand-written. Generator: a Rust test-side
   serializer round-trip that emits `wire_encode(&dto)` bytes into a committed fixture file under
   the query-types wire tests; TypeScript/napi consume the same committed bytes. No hand-counted
   byte vector is committed from this design.
2. **Vector home.** `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/` — new
   vectors go INSIDE the existing `wire_dictionary_decode_tests.rs` / a new module under the
   existing `wire_dictionary/` folder, NOT as a new immediate child of `wire/tests/` (7 entries
   already: `db_message_tests.rs`, `mod.rs`, `repl_tests.rs`, `seed_identity_tests.rs`,
   `seed_subscription/`, `value_types/`, `wire_dictionary/`) and NOT as a new immediate child of
   `wire/codec/` (also 7 entries, per step-7 doc §7).
3. **Per-crate consumer tests** (all new files inside EXISTING directories, keeping every
   directory at ≤7 entries):
   - `shamir-client`: numeric-body encode/decode of `roundtrip` fixtures (mock server pair:
     numeric reply mirrored; named refusal after flip) under the existing
     `crates/client/shamir-client/src/tests/`; token REST header + refusal tests under the
     existing token tests directory.
   - `shamir-client-node`: FFI-stays-named tests already exist (`src/tests/error_wire.rs`);
     add numeric-network-leg byte-parity tests inside that existing `src/tests/` directory.
   - `shamir-server/shell`: connection-matrix regression (SCRAM-TCP, IPC, token WSS, token REST)
     inside the existing `shell/tests/` tree; shell output goldens unchanged.
   - `shamir-sync`: token-WS strict dispatch (named root, numeric root, mixed/malformed →
     codec-neutral outer error) inside the existing `sync/connection` test locations.
   - TS parity: #2030 consumes the same fixture bytes (dictionary §3.7: decode maps as `Map`,
     strictness before key normalization).
4. **Required negatives** (dictionary §3.3 / spike ruling 3): string identifier inside a numeric
   body is a typed error, in the production decoder, at every shape; signed marker carrying a
   valid index is a typed error; positional array at a struct site is a typed error.
5. **Live suites**: normal PR CI does not run the TS/napi live suites; the flip PR runs them by
   dispatch and records green runs (dictionary §3.9) — an acceptance item of WIRE-DICT-5, listed
   here because the client flip is what triggers it.

**Protocol-spec pages to update** (pages opened for section headings; the paragraph list below
uses those headings):

- `docs/guide-docs/client-server-protocol-spec/TRANSPORT_TCP.md` — "2. Framing" and
  "6. Session Frame Format": state that the DB body inside the session frame is self-identifying
  (named map or one-entry numeric root) and replies mirror it.
- `docs/guide-docs/client-server-protocol-spec/TRANSPORT_UNIX.md` — "2. Framing" and
  "8. Session Frame Format": same statement for IPC.
- `docs/guide-docs/client-server-protocol-spec/TRANSPORT_WS.md` — "5. Session Frame Format":
  same statement; note browser WS needs no header (every WS body is sniffed).
- `docs/guide-docs/client-server-protocol-spec/TOKEN_API.md` — "9. REST (каналы 1 и 3)" and
  "10. WebSocket (каналы 2 и 4)": document `X-Shamir-Body-Codec` (absent = named until removal;
  after removal explicit `named` → HTTP 400 numeric refusal; proxy stripping documented),
  the mirrored reply, and the refusal semantics.
- `docs/guide-docs/client-server-protocol-spec/TOKEN_LOGIN_HTTP.md` — "1. Endpoints and exact
  wire contract" and "7. HTTP statuses and exact bodies": clarify login handshake bodies stay
  named and are independent of the DB body codec.
- `docs/guide-docs/client-server-protocol-spec/SESSION_RESUMPTION.md` — "5. Resume Flow":
  resume frames stay named/compact; the body codec after resume follows the request.
- `docs/guide-docs/client-server-protocol-spec/SUBSCRIPTIONS.md` — "8. PushEnvelope": payload
  bytes use the codec captured from the subscribing request; envelope unchanged.
- `docs/guide-docs/client-server-protocol-spec/NUMERIC_WIRE_SEMANTICS.md` — "Wire representation":
  add the root grammar and client selector rules (or link to the page the decode-points sibling
  creates).
- `docs/guide-docs/client-server-protocol-spec/README.md` — "Версионирование": record that the
  body codec is not a handshake or query-language version.

## 6. Dependency-first implementation rounds (≤5 items per round)

Hard prerequisite: server strict dispatch at all three decode sites plus `encode_reply` mirroring
(dictionary §3.6) and package-2 steps 6 (roots) and 7 (reply DTOs) landed. Nothing in rounds R2+
may ship to CI-enabled clients before that.

- **R0 — can start NOW, before package-2 steps 6/7** (pure plumbing, no behavior change):
  1. `crates/client/shamir-client/src/client/api/request.rs` — add the numeric encode/decode
     entry siblings next to `encode_named_into` (:52-57), unused (or behind a test-only caller).
  2. `crates/client/shamir-client/src/client/session/token/http_client.rs` (:100-108) +
     `crates/client/shamir-client/src/client/transport/token/*` — plumb the
     `X-Shamir-Body-Codec` header constant and transport option, unset by default.
  3. `crates/server/shamir-server/shell/connect/{scram.rs,token.rs}` — no code; add the
     connection-matrix test skeleton under the existing `shell/tests/` directories.
  4. `crates/client/shamir-client-node/src/{client.rs,lib.rs}` — add "FFI stays named"
     assertion tests (existing `src/tests/`).
  5. Fixture generator scaffolding inside `crates/query/shamir-query-types/src/wire/tests/`
     existing folders (writes vectors, reads them back; no production caller).
  Also independent now: the token-WS strict-dispatch test scaffolding for S3 in `shamir-sync`
  (the dispatch itself is #2064's).
- **R1 — mux switch (blocks on step 6 roots)**: C1 numeric entry wired into C2; C4/C5 switched
  to `wire_decode`; demux C3/C6/C7 untouched. Files: `request.rs`,
  `crates/client/shamir-client/src/client/session/mux/{reader.rs}` (reader untouched — tests
  only). Owner #2029.
- **R2 — token REST + token WS client legs**: C8 (+ header), C9, C10; S2/S3 mirror tests.
  Files: `client/session/token/http_client.rs`, `client/transport/token/status.rs`,
  `shamir-sync .../token_ws/token_loop.rs` (test-side only; production dispatch is #2064).
- **R3 — shell rebuild + napi network leg**: shell against migrated SDK (no shell source change
  beyond version bump if any), napi core-client rebuild with FFI-named assertions green. Files:
  `shell/connect/*` (tests), `shamir-client-node/src/*` (tests only expected).
- **R4 — reply-side readers**: export bridge → typed boundary (`mux/export.rs`),
  `receipts/client_ops.rs`, `receipts/schema_migration/{status,plan,apply}.rs` — each AFTER its
  step-7 type lands (step-7 doc §6 rounds 1-5 govern the order); `receipts/extract.rs:113,133`
  only after its producer mapping is traced (open question §7 Q4).
- **R5 — push payload + flip prep**: client push payload decode with captured codec; reactive
  e2e decoding assertion; prepare the WIRE-DICT-5 flip dispatch list.

## 7. Owner questions and open questions

### Owner questions (context / options / recommendation)

1. **Selector agreement without the decode-points sibling.** Context: the sibling design
   `wire-dict-2-decode-points.md` is absent here; §2 of this document assumes the dictionary §3.6
   root-sniff + REST header. Options: (a) accept §3.6 as the selector of record; (b) wait for the
   sibling and reconcile. Recommendation: (a) now, with a mandatory reconciliation note before R1
   merges — §3.6 is already the committed ruling.
2. **`receipts/extract.rs` producer mapping.** Context: `extract.rs:113,133` read `receipt` /
   `value` from a result map; the producing op was not opened here. Options: (a) trace and
   convert with the typed boundary; (b) leave on the named leftover if the producer stays a
   QueryValue projection. Recommendation: (a) trace during R4, convert only with evidence.
3. **Interner admin payload (`ops.rs:86-105`).** Context: protocol-produced `epoch`/`entries`/
   `mappings` map read by string; not in any step ledger shard. Options: (a) assign to a
   package-2 step as a typed payload; (b) declare it data-plane and keep strings. Recommendation:
   (a) — the payload is server-produced protocol state, not user data.
4. **`in_doubt_reason` and raw-presence checks.** Context: the server status projection emits a
   field the DTO lacks (`schema_migration.rs` projection; client check `status.rs:161-175`);
   step-7 §3 flags the same. Options: (a) extend the typed DTO; (b) keep a named leftover map
   alongside the typed decode. Recommendation: (b) for the flip, (a) as a follow-up server
   change.
5. **Caller-migration ownership statement** (dictionary part I-7): confirm this task (#2029)
   owns exactly the client/shell/napi caller migration named in §2, server callers staying with
   #2063/#2064, TS with #2030.

### Open questions ranked by chance of a failed CI round

1. **Selector disagreement with `wire-dict-2-decode-points.md`** (P1). Next source: that file on
   branch `wire-dict-2-points`. Failure mode: REST clients send the wrong header or the server
   sniffs differently → every REST CI round fails.
2. **Strict-dispatch ordering: a numeric client landing before all three server decode sites**
   (P1). Next sources: `handler/core.rs:556-579`, `http_rest/executor.rs:226-241`,
   `token_loop.rs:343-359`. Failure mode: numeric bytes hit a named-only decoder in one leg.
3. **Root-grammar bytes of a full `Execute` oracle** (P1, from dictionary §H "not established").
   Next source: package-2 step 6 output and `wire/db_message.rs` tests. Failure mode: client
   bytes that the real server refuses (signed vs unsigned marker, `{id:nil}` root units).
4. **`extract.rs` producer identity** (P2). Next source: callers of the function containing
   `extract.rs:113` and the producing admin op in `shamir-db`.
5. **napi live-suite visibility** (P2): normal CI does not run it; a flip-regression there is
   caught only by dispatch (dictionary §3.9). Next source: `.github/workflows/ci.yml` dispatch
   jobs.

## 8. Verification record

- Not verified: the contents of `wire-dict-2-decode-points.md` (absent here); the step-3/4/5
  grammar documents were confirmed present but their per-type grammar was not restated (their
  step-6/7 dependency status is cited from the dictionary part I-3 instead).
- Not verified: `SeedRepositoryStatus` producer/reader (kept pending); the `extract.rs` producer
  mapping; the `SchemaMigrationPlanResult` "persisted" snapshot label (unverified in step-7 §2
  and not re-asserted here).
- No byte vector in this document is runtime-observed; all byte shapes are delegated to the
  §5 generated-vector plan.
- No cargo, npm, tsc or test command was run; no file other than this document was created or
  edited.
