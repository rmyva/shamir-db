## AUTH-KEY-IMPL implementation plan (read-only)

Basis: read the design `docs/dev-artifacts/design/auth-key-session.md`, the owner answers in `docs/dev-artifacts/reports/2026-12-15-owner-decisions.md`, the token-removal review `docs/dev-artifacts/reports/review-token-removal.md`, and the current tree at `dd0c329e4`. No files were changed; no cargo, tests, npm or build ran. All statuses below are **OBSERVED in source**, not runtime-verified; the full-tier CI run on this head was not inspected.

Important baseline correction: the design's §2 paths for token REST/WS/HTTP-login (`P/.../http_rest`, `P/.../http_login`, `Y/.../token_ws`, `S/shell/connect/token.rs`, `R/.../session/token`, `T/.../token-client.ts`, `N/src/token`) no longer exist — removed on this branch. What remains live is the **wire contract** (token-admin DTOs/IDs/HMAC tags), the **SCRAM-PIN v2 session/ticket machinery**, and **no database REST listener at all** (`server_launcher/http/mod.rs` is a boot guard only; `crates/net/shamir-transport-http` is gone; `docs/guide-docs/client-server-protocol-spec/README.md:67` states REST returns with AUTH-KEY-IMPL).

---

### (1) Design requirements vs current code

Status: `done` / `partly` / `missing`.

#### §3 Login and key registration

| Requirement | Status | Evidence / where it lives or would live |
|---|---|---|
| Ed25519 credential: canonical 32-byte key, 64-byte signature, strict verification | **partly** | Strict verify primitive exists for server identity only: `crates/net/shamir-connect/src/common/primitives/crypto.rs:336` (`ed25519_verify_strict`), mirrored in TS `crates/client/shamir-client-ts/src/core/protocol/scram.ts:103-160`. No user credential-key type, no key login, no credential proof transcript. |
| Browser WebCrypto non-extractable key persisted in IndexedDB; feature test; explicit password SCRAM fallback | **missing** | TS browser platform uses `@noble/ed25519` (JS) and `crypto.getRandomValues` only: `crates/client/shamir-client-ts/src/platform/browser.ts`. No WebCrypto Ed25519, no IndexedDB, no key-login UI path. |
| P-256 optional compatibility profile | **missing / not required** | Owner decision 2026-12-15 #1: Ed25519 only, no P-256. |
| Directory keyspace keyed `(user_id, kid)` with algorithm, pubkey, fingerprint, label, times, credential epoch; cap 8/user; keep verifiers; password-disabled flag for key-only accounts; atomic batch | **missing** | Directory has only `users_v1`, `user_id_to_name_v1`, `principal64_to_name_v1` and fjall atomic batch: `crates/server/shamir-server-security/src/security/user_directory/record.rs:15-27`, `directory.rs:637`, `read_modify_write` at `directory.rs:379`. `PersistedUser` has `disabled` (imported users) but no credential epoch, no password-login-disabled flag, no keys keyspace (`record.rs:83-140`). |
| Enrollment: list/add/revoke ops with new IDs; fresh primary auth on pinned native channel or secured local admin IPC; target-user authorization; single-use enrollment signature by the new key; never accept a submitted pubkey as ownership; audit; last-recovery-credential guard | **missing** | Existing admin ops are `create_user`/`kick_session`/`update_user`/`unlock_user` in `crates/net/shamir-connect/src/server/ops/admin.rs:99,154,208,275`; directory admin `directory_admin.rs:40,151,205,254,305`; shell admin commands. No key enrollment, no step-up fresh-auth gate, no enrollment signature. |
| Key login: hello (method/version, user, kid, algorithm, client nonce, audience, session signing pubkey), server nonce/challenge id/expiry/identity sig; fixed-order length-delimited transcript covering all hello fields, server identity, authority, origin, listener/profile, transport, binding mode, exporter or no-export marker; distinct domain tags | **missing** | Only SCRAM v2 handshake exists: `crates/net/shamir-connect/src/common/messages/wire.rs`, `crates/server/shamir-sync/src/sync/connection/session/wire.rs` (`AuthInit`, `ChallengeV2`, `ClientProof`, `AuthOk`), `crates/net/shamir-connect/src/server/auth/handshake.rs` (`challenge_signed`, `verify_proof`), `crates/server/shamir-sync/src/sync/connection/handshake.rs`. Domain tags list has SCRAM/identity/resume only: `common/primitives/domain_tags.rs`. |
| Client checks expected authority/audience/pin/rotation chain before signing; server consumes pending challenge once; verifies credential + session-key possession; rechecks user/key at admission; unknown/revoked keys equal work; no DB dispatch before signed grant | **missing** | Pin/rotation-before-sign exists only for SCRAM challenge verification (`client/handshake.rs`, TS `verifyChallengeIdentity`). No key challenge state, no session-key confirmation, no admission recheck of key state. |
| Password login: keep SCRAM v2, add mandatory session-activation exchange after v2 and before dispatch; no old ticket or usable bearer SID; HKDF-SHA-256 holder key from verified SCRAM client key + transcript hash; MAC over activation challenge, SID, audience, origin, binding profile; wipe material; omission cannot fall through | **missing** | SCRAM v2 exists. Server recovers client key inside verify (`common/primitives/scram.rs:88-102`) but never derives/exposes an activation key. `hkdf_sha256` exists (`common/primitives/crypto.rs:202`). Handshake goes straight to `request_loop` after `auth_ok` (`sync/connection/handshake.rs:932`). |
| Holder key: key-login ephemeral signing key; password-login derived MAC key; same session state machine; do not use admin HMAC as holder proof | **missing** | Admin HMAC is still derived from SID alone: `crates/net/shamir-connect/src/server/state/session.rs` (`hmac_key`/`derive_hmac_key`) and `common/primitives/crypto.rs:157`. It must stay only as deliberate-op confirmation, not holder proof. |

#### §4 Session token, rotation, resumption

| Requirement | Status | Evidence / where it would live |
|---|---|---|
| Opaque 32-byte handle (`ss1.` base64url on HTTP), digest-indexed server-local family with immutable user id, credential id/epoch, holder key, audience, binding profile, connection epoch, generation, deadlines, revocation; internal session identity separate from wire handle | **missing** | Today the 32-byte `session_id` is both the credential and the map key: `RequestEnvelope.session_id` (`common/messages/envelope.rs:37-60`), `Session.session_id` (`server/state/session.rs:136`), `SessionStore` keyed by sid (`server/infra/session_store.rs`). |
| Per-request proof over `(domain, handle digest, generation, connection nonce, direction, seq, request id, hash of exact envelope bytes)`; write-order sequence claimed before parallel dispatch; new space only with fresh connection nonce; reject duplicates/gaps/wrap; REST one-use nonces; numeric OQL/DDL bytes unchanged inside framing | **missing** | Envelope is `[role, sid, rid, req]`; dispatch only looks up SID (`server/infra/dispatch.rs:165-215`); `request_loop` receives connection `sid` but discards it (`sync/connection/request_loop.rs:156,468`), so any valid SID works on any connection. |
| Rotation: fresh handle + 32-byte generation nonce at activation, every 5 min, every reconnect; nonce in every proof; single CAS; zero grace for new admissions; up to 5 s for admitted work; serialize in SDK; lost successor → full login; never extends 15 min idle/8 h absolute; keepalive/rotation not user activity | **missing** | No handle rotation or generation family. Current limits: `MAX_SESSIONS_PER_USER=16` (`server/state/session.rs:437`), `is_expired` idle/absolute (`session.rs`), `SESSION_MAX_AGE_NS` (`server/auth/handshake.rs`). |
| Resume: replace encrypted bearer ticket; present current handle, fresh server-signed challenge, prove existing holder key over both nonces, generation and new channel; atomic rotate, detach old connection, cancel its work; same server/audience/binding class only; never compare exporter bytes; restart/restore/expiry/failover → primary login; no legacy `ResumeInit`/ticket upgrade | **partly (legacy present, new missing)** | AES-GCM ticket + durable counters exist: `server/state/ticket.rs`, `server/state/resume.rs`, `server/infra/durable_counters.rs` (`durable-fjall`), `sync/connection/session/scram/resume.rs:48-136`, `session/wire.rs` (`ResumeInit`, `ResumeOkWire`, `ResumeProofInit`), tests under `server/tests/session_flow/`. To be replaced/removed. |
| Revocation: logout/kick kills family; key revoke kills its families; password reset/disable/delete/role change/restore/emergency/revoke-all fence affected families; recheck current directory authorization at admission/resume/protected dispatch; cancel sockets, subscriptions, outstanding REST nonces; no reversal of committed writes | **partly** | Kick exists (`server/ops/admin.rs:154`), `tickets_invalid_before_ns` floor checked at dispatch (`dispatch.rs:185-192`), role/update paths bump floor (`user_directory/directory.rs:541,682,702,740`). Missing: per-family kill on key revoke, directory-authorization recheck at admission/protected dispatch (permissions are a frozen snapshot, `session.rs:37-60`), REST nonce cancellation. |
| Bounds: `scc` maps + workspace hasher, `ArcSwap`/CAS family generations, atomic admission counters, bounded indexes; no per-request disk write/global mutex/`scc::len()`; 16 families/user, 16,384/node, 256 pending logins/node, 8/subnet, 4 KiB pre-auth, 15 s key challenge, KDF-aware SCRAM budget; bound workers/nonce pools/cleanup; release permits; no secrets in logs | **partly** | Existing: `MAX_SESSIONS_PER_USER=16`, `MAX_PRE_AUTH_FRAME=4 KiB` (`common/model/types.rs:115`), KDF-aware budget `max(15s, kdf_time*5)` (`sync/connection/handshake.rs:102`), atomic counters in admission/session. `SessionStore` is DashMap + rustc-hash, not `scc`; `shamir-connect` has no `scc`/`shamir-collections` dependency (`crates/net/shamir-connect/Cargo.toml`). No pending-login cap, verification-worker pool, or nonce pools. |

#### §5 Browser and REST

| Requirement | Status | Evidence / where it lives or would live |
|---|---|---|
| Browser: existing browser-profile WSS listener for key or password login; HTTPS/WSS externally; exact Origin/Host; trusted proxy config; HSTS; no TLS early data; no credentials in cookies/URL/subprotocol/upgrade headers; handle/holder in memory; reload = login; IndexedDB key may survive; non-extractable not safe from same-origin code | **partly** | Browser WSS `/shamir/v1/browser` exists with origin allowlist and canonical authority: `crates/net/shamir-transport-ws/src/server.rs:25,191-280`, `crates/server/shamir-server-security/src/security/perimeter/http_ws/policy.rs`, config validation `boot/config.rs:52-60`. TLS 1.3/no-early-data in Rust connector (`shamir-client/src/client/transport/tls_trust.rs`). Missing: key login, IndexedDB, Host check, HSTS/proxy config, handle/holder lifecycle. |
| Database REST (`ping`, stateless `request`) kept; REST-only session via authenticated WS control connection for configured HTTPS authority; no password-to-token HTTP routes; stream handle not valid on REST and vice versa | **missing** | REST listener removed entirely: `server_launcher/http/mod.rs` (boot guard only), no `crates/net/shamir-transport-http`, no `/shamir/v1/ping|request` routes. Monitoring HTTP survives (`observability/mod.rs:632-636`: `/healthz`, `/readyz`, `/metrics`, `/info`). |
| Over control connection: up to 32 one-use 32-byte REST nonces per family, ≤30 s, one generation; `Authorization: ShamirSession <handle>` + holder proof over domain/version/gen nonce/request nonce/method/canonical authority/exact path/content-type/codec/request id/SHA-256 actual body; reject queries/ambiguous targets/duplicate security headers/redirects/content transforms; header/body limits first, stream/hash bounded, verify, atomically consume nonce against live generation, authorize and dispatch same bytes; parallel uses distinct nonces; TLS, `no-store`, no ambient creds, same-origin; stateless (no tx/cursors/subscriptions/credential admin/replication); lost write reply = unknown outcome | **missing** | No REST code, no nonce issuance on WS, no `ShamirSession` header. |

#### §6 Threat model
Acceptance criteria only; no separate code item. The guarantees map to §3–§5 above.

#### §7 Removal and deployment order

| Step | Status | Evidence |
|---|---|---|
| 7.1 Prepare/inventory/provision | **partly (process)** | Old token surface removed in code; key provisioning/enrollment tooling does not exist yet. |
| 7.2 Stop issuance and disable bearer acceptance; no mixed-version pool | **partly** | Token clients/routes/config/HTTP-login are gone; four token-admin wire ops are still decodable and refused at dispatch with typed `not_supported` → `WireFaultCode::UnsupportedOperation` (`crates/server/shamir-server/src/engine/db_handler/handler/core.rs:749-758`, pinned in `tests/misc/invalid_request_tests.rs`). Old bearer SID dispatch still exists (that is the session itself). |
| 7.3 Storage: never open/scan/import `api_tokens_v1`; retire `token_key`; preserve shared invalidation/audit/bootstrap/admin confirmations/unrelated continuation tokens; reject obsolete config with actionable startup error | **partly** | Old store not opened; legacy `token_key` silently ignored (`engine/server_meta.rs:243`); `api_tokens` reserved (`crates/engine/shamir-db/src/shamir_db/shamir_db/catalog/reserved_db_names.rs:15`). Obsolete config: top-level `Config` has `deny_unknown_fields` (`boot/config.rs:96-98`) so `tokens:`/`kind: http` fail; but `SecurityConfig` lacks `deny_unknown_fields` and `ListenerConfig` silently ignores stale flat HTTP keys (review errata #2/#3) — actionable startup error incomplete. |
| 7.4 Catalogue and rollback: keep `api_tokens` reserved; forward format stamp under maintenance lock refusing old writers including restore; archive/purge offline; epoch-1 fixture immutable; update backup/restore, dump exclusions, fixture generator, runbook | **partly** | Reserved name done; epoch-1 fixture present with `api_tokens` dir (`tests/misc/fixtures/reference_epoch_1/`). Format epochs both `1` with "until the release commit" comment (`crates/server/shamir-sync/src/format_stamp/model/epochs.rs:1-10`) — no forward bump. Fixture generator no longer mints tokens/bearer (grep found only bootstrap token + rate-burst comments in `scripts/runners/make_reference_datadir.py`) — review F2 appears already resolved on this head (OBSERVED by grep only). |
| 7.5 Wire: tombstone request IDs 13–16, response IDs 7–10, admin HMAC tags 0x0020–0x0023; never renumber adjacent cursor/activity ops; remove builders/DTOs/dispatch/SDK/napi/shell options only with accepting-path removal | **missing** | All still live: `crates/query/shamir-query-types/src/wire/db_message.rs:261-300,688-700`; `wire/preflight/reply/db_response_codec.rs:288-299,480-481,569-576`; `wire/mod.rs:20-21`; `security/auth/token_admin/**`; `security/hmac.rs:88-91` (`0x0020–0x0023`); `shamir-query-builder/src/wire/admin/token_admin/**` + `admin/mod.rs:16`; `wire-dictionary.json:405,459,479,840-868`; TS generated `ids.gen.ts:30-32,52-54`; `numeric_vectors.json:1518,1716,1724`; `slot_manifest.txt` marks 13–16/7–10 `live`. |
| 7.6 Docs/tests: retire active token docs; revise AUTH_PROTOCOL/SESSION_RESUMPTION/CLIENT_BROWSER/SECURITY_MODEL/diagrams/dictionary/SDK guides; convert positive legacy vectors to rejection fixtures; replace coverage | **partly** | `TOKEN_API.md`/`TOKEN_LOGIN_HTTP.md` are gone from the spec dir and README explains removal (`README.md:67`); new-design docs not written. Orphan positive vector `crates/net/shamir-connect/test-vectors/http_login_transcript_v1.json` still present (review F6). TLS-trust hostile tests missing (review F5). `CloseCause::PeerClosed` no longer found (review F4 resolved). |

---

### (2) Lanes (disjoint file sets)

All lanes merge into **one candidate branch**, not independently deployable half-protocols (design §9). Every lane owns its listed tree **including tests** inside it. `cargo check/clippy/fmt -p <crate>` and `check_layout.py` are the only local gates; tests run in CI.

#### Lane 1 — Wire contract (first)
- **Owns:** `crates/query/shamir-query-types/**` (incl. `wire/**`, `security/hmac.rs`, `security/auth/**`, `wire/tests/wire_dictionary/**`, `test-vectors/admin_hmac_v2.*`), `crates/query/shamir-query-builder/**`, `crates/query/shamir-wire-derive/**` (if the derive changes), `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`.
- **Goal:** tombstone DbRequest 13–16, DbResponse 7–10 and HMAC tags 0x0020–0x0023 without renumbering 17–22 / 11–27; remove token-admin DTOs/builders/re-exports; add new key-admin request/response DTOs + builders at new IDs (list/add/revoke keys; enrollment challenge if it rides the DB channel); keep `api_tokens` reserved.
- **Observable acceptance:** historical bytes for 13–16 / 7–10 and old HMAC tags rejected (decode/HMAC fixtures); adjacent IDs and names unchanged in `slot_manifest.txt`; new builders round-trip; dictionary regenerated and ledger manifest updated; `check/clippy/fmt` green on both query crates in CI; TS wire-dict suites re-pinned by lane 7.
- **Coupling:** removing `DbRequest` variants breaks exhaustive matches in lane-5 files (`shamir-server/src/engine/db_handler/handler/core.rs:752-758`, tests); L1 alone does not compile `shamir-server` — it must integrate with L5 on the candidate branch.

#### Lane 2 — Crypto/session core (after L1 contract; primitives may start in parallel, merge after L1)
- **Owns:** `crates/net/shamir-connect/**` (incl. `common/primitives/**`, `common/messages/**`, `server/auth/**`, `server/state/**`, `server/infra/**`, `tests/**`, `test-vectors/**`).
- **Goal:** Ed25519 credential + key-login state machine; SCRAM activation exchange and HKDF holder key; opaque handle/generation family store (scc + ArcSwap/CAS, bounds); proof-carrying envelope/proof types and domain tags; delete ticket/resume/durable-counter code; delete orphan `http_login_transcript_v1.*`.
- **Observable acceptance:** independent byte vectors for every transcript/domain tag; bad pin/rotation chain fails before proof; holder substitution, stolen handle, replay, expiry, rotation race, old ticket and old activation-less SCRAM rejected; no ticket/token symbols remain; bounds and no-secret-in-log tests.
- **Coupling:** changes `common/messages/envelope.rs` and wire views consumed by L4/L6/L7.

#### Lane 3 — Directory/perimeter (after L1–L2)
- **Owns:** `crates/server/shamir-server-security/**` (user_directory keyspaces/record/admin ops + tests, `perimeter/**`, `service/**`, observability tests in the crate).
- **Goal:** keys keyspace `(user_id, kid)` with algorithm/pubkey/fingerprint/label/times/epoch; credential metadata (epoch, password-disabled); atomic enrollment/revocation with 8-key cap, last-recovery-credential guard and audit; authority policy helpers used by REST/browser.
- **Observable acceptance:** atomic enrollment/revocation/disabled-user race tests; old MAC store never loaded; keys and proofs never in logs; `check/clippy/fmt` green.

#### Lane 4 — Transport/dispatch (after L2)
- **Owns:** `crates/server/shamir-sync/**` (incl. `format_stamp/**`), `crates/net/shamir-transport-{tcp,ws,ipc}/**`, new `crates/net/shamir-transport-http/**` (if approved), `crates/devtools/shamir-scram-test-support/**`.
- **Goal:** strict pre-auth dispatch; connection-bound proof-carrying request loop with sequence enforcement; remove SID-only path; REST listener with `ShamirSession` + one-use nonces (if approved); format-stamp epoch change if approved.
- **Observable acceptance:** replay/duplicate sequence/gap/wrap rejected; one-winner rebind; exporter/profile binding; disconnect cleanup; REST body substitution and duplicate nonces denied; numeric OQL/DDL bodies unchanged inside framing.

#### Lane 5 — Server/cutover (integrates L1–L4)
- **Owns:** `crates/server/shamir-server/**` except `shell/**`; `crates/engine/shamir-db/**`.
- **Goal:** strict obsolete-config rejection (`SecurityConfig`/`ListenerConfig` unknown keys, `login_enumeration_hardening`); remove token-admin dispatch arms once tombstoned; recheck current directory authorization at admission/protected dispatch; restart kills sessions; live revoke stops pushes; keep `api_tokens` reserved and epoch-1 fixture immutable; convert `tests/misc/invalid_request_tests.rs` token-op oracle to the new rejection contract.
- **Observable acceptance:** epoch-1 data dir boots/restores and never authorizes old records; unchanged users and reserved names; all obsolete routes/config/CLI refused; restart kills sessions; live revoke stops pushes; `check/clippy/fmt` green.

#### Lane 6 — Rust SDK/shell (after L1–L2)
- **Owns:** `crates/client/shamir-client/**`, `crates/server/shamir-server/shell/**`.
- **Goal:** both logins (key + SCRAM activation), holder lifecycle, reconnect/rotation, REST unknown-write outcome; shell profile/`AuthKind` updated to reject obsolete profiles without exposing secrets; shell key-enrollment commands.
- **Observable acceptance:** both logins and rotation/reconnect exercised; old profiles rejected; no token/bearer options remain.

#### Lane 7 — Browser/TS (after L1, L2, and L4 for REST client)
- **Owns:** `crates/client/shamir-client-ts/**` (including regenerated `src/core/support/wire-dict/ids/generated/ids.gen.ts` and TS wire-dict tests).
- **Goal:** WebCrypto Ed25519 non-extractable key + IndexedDB + feature test with explicit SCRAM fallback; browser WSS key login; in-memory handle/holder; rotation; REST nonce client; no Node imports in browser entry; regenerate ids from lane 1's dictionary.
- **Observable acceptance:** real browser WebCrypto/IndexedDB and SCRAM WSS tests; no-export policy; REST concurrency; no silent algorithm fallback; generated ids match dictionary.

#### Lane 8 — napi (after L6)
- **Owns:** `crates/client/shamir-client-node/**` (incl. `native/index.js`, `native/index.d.ts`, `js/wrapper.*`).
- **Goal:** expose both logins and session lifecycle; keep generated declarations in sync; no callable token bindings or stale exports.
- **Observable acceptance:** packaged consumer exercises both logins; generated declaration drift check green.

#### Lane 9 — Release verification/docs (last)
- **Owns:** `crates/devtools/shamir-e2e/**`, root `tests/**`, `scripts/**`, root manifests/lock, `deploy/**`, docs except lane 1's dictionary (AUTH_PROTOCOL, SESSION_RESUMPTION, CLIENT_BROWSER, SECURITY_MODEL, diagrams, README, ops guide, design status, runbook), `scripts/runners/make_reference_datadir.py`, `scripts/ci/matrix/edges.toml`.
- **Goal:** cross-client/OS matrix; old credential rejected on every listener; restore/rollback fence; replay race causes one DB effect; unchanged monitoring and numeric query results; scan shipped artifacts for obsolete routes/exports; update fixture generator; docs.
- **Observable acceptance:** full CI matrix green; shipped-artifact scan clean; epoch-1/upgrade/restore e2e; root TS e2e passes (`tests/e2e/tests/21-connection-matrix.test.js:682-688` retired-token assertions retained).

#### Order constraints
1. **L1 before L2's merge** (new key-admin wire IDs); L2 primitives can be written in parallel but cannot merge ahead of L1.
2. **L1 + L2 before L3, L4, L6, L7.**
3. **L1–L4 before L5** (L5 is the integration lane; L1 removes enum variants L5 matches on).
4. **L6 before L8.** **L4 before L7's REST client**; **L1 before L7's generated ids**.
5. **All before L9.**
6. Practical waves: W0 = L1; W1 = L2; W2 = L3, L4, L6, L7 (parallel); W3 = L5, L8 (parallel); W4 = L9.
7. Because of compile coupling (L1 removes variants matched in `shamir-server`; L2 replaces the envelope used by `shamir-sync`/clients), the candidate branch is only expected to compile at the end of each wave, not after every lane.

---

### (3) Risks

**Numeric wire**
- **ID renumbering hazard (highest):** `DbRequest` uses `#[derive(WireCodec)]` with declaration-order IDs (`wire/db_message.rs:69-74`); removing four variants would shift 17–22. L1 must add explicit numeric IDs/tombstone slots to the derive or equivalent reserved-variant mechanism (precedent: skipped field-slot tombstones in `wire/codec/indexed_keys.rs:91-121`; reserved IDs in `slot_manifest.txt`/`manifest.rs`). `DbResponse` is hand-written with explicit numeric match arms (`wire/preflight/reply/db_response_codec.rs`).
- **Frozen-slot gate:** `slot_manifest.txt`/`manifest.rs` derives expected slots from production and fails on any same-count swap, renumber or removed case; changing 13–16/7–10 from `live` to `reserved` must update the manifest and its tests in the same commit. `named_surface.txt` register has counters and a shrinking-only mechanical baseline.
- **HMAC tag space:** `security/hmac.rs` `OpTag` 0x0020–0x0023 must stay reserved (not reused); vectors `test-vectors/admin_hmac_v2.json`, generator `admin_hmac_v2_reference.py`, TS `core/protocol/__tests__/hmac.test.ts:80-82` (currently filters token vectors) must move to rejection fixtures.
- **Shared corpus:** `wire/tests/wire_dictionary/vectors/numeric_vectors.json:1518,1716,1724` and `wire-dictionary.json` are read by Rust query-types tests, TS wire-dict suites and the Node `error_wire` target (`scripts/ci/matrix/edges.toml:18-30,142-153`). Generated `ids.gen.ts:30-32,52-54` must be regenerated; TS tests enumerate token names (`root-terminal.test.ts:714-715`, `root-ext-enum-vectors.test.ts:200,218`).
- **Session-framing vectors:** `crates/net/shamir-connect/test-vectors/numeric_session_envelopes.json`, `auth_ok_base.msgpack`, `resume_ok.msgpack` and TS `protocol.ts`/wire-dict vectors pin the `[role, sid, rid, req]` envelope; replacing it is expected but must be coordinated between L2, L4, L7, L9.
- **Keep-pinned data names:** `api_tokens` in `reserved_db_names.rs:15` and restore registry tests (`sync/durability/backup/restore/tests/wire_registry_tests.rs:28`), plus immutable `reference_epoch_1/api_tokens` fixture.
- **New crate:** if REST is rebuilt as `crates/net/shamir-transport-http`, workspace crate count changes 41→42 (update AGENTS/CLAUDE tables), `Cargo.lock` regeneration is lane 9/orchestrator, group `net` stays under 7.

**Concurrent CI-fix lanes and sibling plans**
- **Server test trees:** L5 owns `crates/server/shamir-server/tests/**` and `src/tests/**`; L9 owns `crates/devtools/shamir-e2e/**` and root `tests/**`. CI-fix lanes touching server tests (`tests/misc/*`, `tests/connection/*`, `tests/e2e/*`, `tests/repl/*`, shared helpers `tests/e2e/helpers/matrix-server.js`, `tests/e2e/main.rs`, `tests/misc/main.rs`) will collide on merge. Mitigation: let the in-flight full-tier CI run on `dd0c329e4` finish and CI-fix lanes land first; L5/L9 branch from that green point and rebase; one lane only per shared helper file.
- **Crates likely touched by CI-fix lanes:** `crates/server/shamir-server/src/engine/server/server_launcher/listeners.rs`, `boot/config.rs`, `server_meta.rs`, `crates/server/shamir-sync/**`, `crates/net/shamir-connect/**` tests. L2 and L4 own entire crates, so any concurrent fix to them must be sequenced before L2/L4 or handed to the owning lane.
- **Sibling plan `namedplan`** almost certainly edits the same query-crate files as L1 (`wire/**`, dictionary, vectors, slot manifest, TS ids). L1 and `namedplan` must not run concurrently on `crates/query/{shamir-query-types,shamir-query-builder}` or `wire-dictionary.json`; sequence one before the other and have the second regenerate dictionary/ids. `shlangplan` touches `shamir-lang`/host, lower collision risk, but `edges.toml` and docs are L9-only.
- **Auth design vs owner decisions:** P-256 is declined (do not implement); restart-forces-login and no cross-restart ticket are confirmed; REST is wanted per owner answer but the code no longer has any REST listener, so L4/L7/L9 scope depends on the REST decision below.

---

### (4) Questions the owner must answer before implementation

1. **Database REST: rebuild now or drop from 0.1.0?**
   - Context: the token removal deleted the whole REST listener and `crates/net/shamir-transport-http` (`server_launcher/http/mod.rs` is a boot guard only); design §5 keeps `ping` + stateless `request` with WS-issued nonces, and the spec README says session REST returns with AUTH-KEY-IMPL.
   - Options: (a) rebuild minimal HTTPS REST (`ping`, stateless `request`) with `ShamirSession` + one-use nonces as a new `crates/net/shamir-transport-http` crate; (b) drop REST for 0.1.0 and amend design/README; (c) rebuild REST inside `shamir-server-security`.
   - Recommendation: (a), owned by lane 4, if REST is a 0.1.0 requirement; otherwise (b) explicitly and remove it from lanes 4/7/9 acceptance. Do not do (c) — it mixes perimeter policy with transport.

2. **How should the wire reserve 13–16 / 7–10 and allocate new key-admin IDs?**
   - Context: `WireCodec` assigns IDs by declaration order; response codec is hand-written; the slot manifest freezes roles; removing variants would renumber cursor/activity ops.
   - Options: (a) extend the derive with explicit numeric IDs and reserved/tombstone slots (like the existing field-slot tombstones), rejecting historical bytes for reserved IDs; (b) keep dummy enum variants that decode and are refused at dispatch; (c) add a separate root for key-admin ops.
   - Recommendation: (a) with reserved slots for 13–16 / 7–10 and new key-admin ops at the next free IDs (28+ on both roots), never reusing freed IDs; keep auth handshake messages outside the OQL/DDL dictionary (owner decision Q2), only key-admin DB ops in it.

3. **Should the proof-carrying session envelope replace the current `[role, sid, rid, req]` envelope outright?**
   - Context: the design authenticates handle digest, generation, connection nonce, direction, sequence, request id and exact envelope hash with the holder key; the current envelope carries the bearer SID and is pinned by Rust/TS vectors.
   - Options: (a) replace the positional envelope with the new proof-carrying shape (breaking compat, allowed); (b) keep the old envelope and add a separate proof frame before each request.
   - Recommendation: (a) — one shape, no dual acceptance path, matching "old formats have no accepting route".

4. **Where do key enrollment operations live, and what is the approval channel?**
   - Context: design requires list/add/revoke with new IDs, fresh primary auth on pinned native channel or secured local admin IPC, target-user authorization, single-use enrollment signature by the new key, audit, last-recovery-credential guard. Today admin ops are `DbRequest` variants (`CreateScramUser`, `SetSuperuser`, `SetReplicator`) with HMAC confirmation, plus shell commands.
   - Options: (a) new `DbRequest`/`DbResponse` ops on the authenticated session, gated by fresh primary auth (native TLS-exporter or local IPC) + enrollment signature, with shell wrappers; (b) shell/local-admin-only operations with no wire op.
   - Recommendation: (a); shell wraps them in lane 6.

5. **What is the directory record shape for keys, credential epoch, password-disabled accounts and restored-backup quarantine?**
   - Context: `PersistedUser` has `disabled` for imported users only; no credential epoch or password-login-disabled flag. Design wants a `(user_id, kid)` keyspace, a credential epoch, key-only accounts with password disabled, and quarantine of restored credentials.
   - Options: (a) add a keys keyspace plus a small per-user credential metadata record (epoch, password-login-enabled, quarantine state) written in the same fjall batch; (b) put key metadata inside `PersistedUser`; (c) reuse `disabled`.
   - Recommendation: (a); never reuse `disabled` (it means imported-and-not-yet-provisioned).

6. **Confirm deleting the encrypted ticket resume and durable counters entirely?**
   - Context: owner decision says restart ends all sessions and no resume ticket across restarts; design replaces the ticket with handle+holder-key resume. Code still has ticket encryption (`server/state/ticket.rs`), resume (`server/state/resume.rs`), `ResumeInit`/`ResumeOkWire`, durable counters (`infra/durable_counters.rs`, `durable-fjall` feature), and many tests.
   - Options: (a) delete all of it and the `durable-fjall` feature; (b) keep the durable counter store for another consumer.
   - Recommendation: (a) — delete; no other consumer is visible in `shamir-connect`.

7. **When is the format stamp epoch bumped?**
   - Context: design §7.4 asks for a forward format stamp under the maintenance lock that refuses old writers including on restore; `format_stamp/model/epochs.rs` currently says both base and current are `1` until the release commit, and no change bumps it before then.
   - Options: (a) bump `CURRENT_FORMAT_EPOCH` to 2 in this program with an epoch-1 upgrade path; (b) keep epoch 1 until the release commit and only test that old token data is ignored and never authorized.
   - Recommendation: (b) per the existing release-commit rule, with an explicit epoch-1 boot/restore test in lane 5/9 and the bump left to the release commit; if the owner wants the fence now, choose (a) and assign it to lane 4 (`format_stamp` is in `shamir-sync`).

8. **Browser Ed25519 policy and fallback UX — confirm?**
   - Context: design wants WebCrypto Ed25519 non-extractable keys in IndexedDB, feature-tested, with an explicit password-SCRAM offer when unsupported, never a JS extractable key or silent switch; owner declined P-256.
   - Options: (a) as designed: Ed25519 key login when WebCrypto supports it, otherwise explicit user-visible SCRAM password login; (b) require Ed25519 and refuse browser login where WebCrypto lacks it.
   - Recommendation: (a), and record the supported-browser matrix in the docs lane.

9. **May `shamir-connect` gain direct `scc` and `shamir-collections` dependencies?**
   - Context: design §4 bounds require `scc` maps with the workspace hasher and `ArcSwap`/CAS generations; `shamir-connect` currently depends on DashMap + rustc-hash and optional `parking_lot`; `scc`/`shamir-collections` are already used by `shamir-server`, `shamir-server-security`, `shamir-sync`.
   - Options: (a) add both to `shamir-connect`; (b) keep DashMap + rustc-hash and add ArcSwap generations only.
   - Recommendation: (a) — existing workspace technology, no new crypto package.

10. **Should obsolete configuration keys be hard startup errors?**
    - Context: `Config` denies unknown top-level keys, but `SecurityConfig` lacks `deny_unknown_fields` (`login_enumeration_hardening` silently ignored) and `ListenerConfig` ignores stale flat HTTP keys on tcp/ws/unix entries; design §7.3 wants an actionable startup error.
    - Options: (a) add `deny_unknown_fields` to `SecurityConfig` and `ListenerConfig` with explicit tests naming the key; (b) document them as ignored.
    - Recommendation: (a), lane 5.
