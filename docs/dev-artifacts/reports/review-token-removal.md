# Review: token removal (task #2343, part 1) — lanes `trrs` + `trsrv` merged into `numeric-fk-int-2210`

Review lane `revtok`, 2026-12-20, READ-ONLY. Scope: `git diff fb4322c51..5e1ea4fe8` (576 files, +713/−83,873) plus the current tree at `d396baa79` (code-identical to `5e1ea4fe8`). Method: read-only git commands, source reading, and one stdlib-only repository scan (`python -I scripts/ci/tests/gates/merge/metrics_inventory.py`, the same class of instant gate as `check_layout.py`; no build, test, cargo or npm command was run). Labels: OBSERVED = read directly in the tree or diff or command output; INFERRED = concluded, not executed.

## Verdict

The removal itself is faithful to the briefs: token clients (Rust, napi), the token REST/WS/HTTP-login server perimeter, the token store/service/CLI, and the whole `crates/net/shamir-transport-http` crate are gone; SCRAM-PIN v2 session paths, the browser-profile session WSS (`shamir-transport-ws` is untouched by the range), the service/monitoring HTTP endpoints (`shamir-server-security` observability over axum) survive; old persisted token data is ignored; the four surviving token-admin wire ops are refused with the typed `WireFaultCode::UnsupportedOperation` fault and pinned by a new oracle. Kept-behavior tests were updated, not weakened (shutdown budget arithmetic got strictly tighter). Kept-behavior module trees are coherent. However, the merge head is RED on the metrics-inventory gate (F1), and several leftovers survive (F2–F9).

## Findings (ranked)

### F1 — HIGH, OBSERVED: metrics-inventory gate fails on the merged head

`python -I scripts/ci/tests/gates/merge/metrics_inventory.py` exits 1 with:

- `exported not documented: shamir_login_http_accounting_dropped`
- `exported not documented: shamir_login_http_pair_slots`
- `documented not exported: shamir_login_http_audit_dropped`
- `documented not exported: shamir_login_http_evictions`
- `documented not exported: shamir_login_http_kdf_ineligible_users`
- `documented not exported: shamir_login_http_pending`
- `unknown metric 'shamir_login_http_total' in deploy/alerts/shamir.rules.yml`
- `unknown metric 'shamir_login_http_total' in deploy/grafana/shamir-dashboard.json`
- `unknown metric 'shamir_token_request_duration_seconds' in deploy/grafana/shamir-dashboard.json`
- `unknown metric 'shamir_token_auth_total' in deploy/grafana/shamir-dashboard.json`

Mechanism: `07-operations.md:800-803` still documents four series whose producers (`perimeter/http_login/pending`, the http-login service) were deleted, while `launch.rs:209-215` still emits `shamir_login_http_pair_slots` and `shamir_login_http_accounting_dropped{reason=pair_quota|pair_table_full}` (the live SCRAM lockout `PairStoreObserver`) whose doc rows were removed. The doc rows were pruned exactly upside-down. Additionally `deploy/alerts/shamir.rules.yml:17` (`ShamirAuthenticationAnomaly` ORs the now-unproduced `shamir_login_http_total`) and the grafana panel "Authentication failures" reference removed series. The fast tier runs the Python helper tests, and `scripts/ci/tests/gates/merge/test_metrics_inventory.py:83-93` (`test_real_tree_contract`) asserts `mi.scan(ROOT) == []` (fails), asserts the removed `shamir_login_http_begin_duration_seconds_bucket` doc row still exists (fails), and reads the deleted `shamir-server-security/src/security/observability/login_histogram.rs` (fails with `FileNotFoundError`). `metrics_inventory.py:58` also still names the deleted `login_histogram.rs` path (tolerated at runtime, stale). Fix direction: restore the two live doc rows (with the real `pair_quota|pair_table_full` reasons), delete the four dead rows, drop `shamir_login_http_total` from the alert expr and the dashboard panel (and the two `shamir_token_*` panels), and update `test_metrics_inventory.py` (bucket pin + deleted-file read). deploy/** was outside both lane write sets, so this is a cross-cutting integration debt, not a lane bug.

### F2 — HIGH, OBSERVED (cross-lane): reference-datadir fixture generator still drives the removed APIs

`scripts/runners/make_reference_datadir.py` (unchanged in the range; design `auth-key-session.md` §7.4 requires updating the fixture generator) still performs "offline token minting" (line 12), mints "one access token for `ref_user`" (line 26), uses `Authorization: Bearer` against `/shamir/v1/ping` (lines 355-380), and sets `TOKEN_LABEL = "reference-epoch-1"` (line 54). Every API it drives (offline `token` CLI, bearer REST) was removed, so the committed epoch-1 fixture can never be regenerated. The committed fixture itself (`crates/server/shamir-server/tests/misc/fixtures/reference_epoch_1`, incl. its audit.log mentioning tokens) is untouched by the range, which matches the design's "keep the epoch-1 fixture immutable".

### F3 — MEDIUM, OBSERVED (cross-lane): root TS e2e and the TS package still target token APIs

`tests/e2e/tests/21-connection-matrix.test.js:15` imports `ShamirTokenHttpClient` and `login` from `shamir-client`; lines 98-117 call `admin.createApiToken` and build token HTTP/WS options against `m.ports.httpTls`. The server no longer exposes any of these; the suite cannot pass on this head, and `crates/client/shamir-client-ts` still carries its token client entry points (owned by the parallel TS lane, not in this range). Design §9 lane 9 owns root `tests/**`; listed here so the integration lane knows the TS lane merge must remove/convert them.

### F4 — MEDIUM, OBSERVED: `CloseCause::PeerClosed` is now a dead variant, and session close codes are demoted

`git grep PeerClosed` across `crates/client/**` and `crates/devtools/**` finds only the definition (`shamir-client/src/error.rs:441`) and its `Display` arm (`:459`) — nothing constructs it anymore. Pre-merge, `session/mux/reader.rs:212` consulted `WsPeerClose::cause_of(&e)` so a tungstenite error carrying a close frame surfaced as `CloseCause::PeerClosed { code, reason }`; commit `7d0b75a6` removed `WsPeerClose` and the `Err(e)` branch now falls through to `CloseCause::Io(e)` (reader.rs:212-215). The variant's doc (error.rs:436-439, "Codes: 4003 no pong, 4010 sid mismatch, 1013 server busy, 1000 normal") now documents codes for a variant that is never produced. The deleted oracle `session/token/tests/close_cause_tests.rs` (`reader_task_maps_ws_close_to_peer_closed`) was the only test pinning this; its subject partially survives (the mapping existed on the kept session path). Either delete the dead variant or restore the code-preserving mapping plus a replacement oracle — silently keeping a dead documented variant violates the "no dead code" owner rule. Note the plain `FrameError::PeerClose -> PeerEof` mapping (reader.rs:206-209) is unchanged pre/post — not a regression.

### F5 — MEDIUM, OBSERVED: hostile-input unit coverage of the surviving TLS trust was deleted with the token tests

`transport/token/tls.rs` was moved (R086) to `transport/tls_trust.rs` as `WssTrust` (`pem` at tls_trust.rs:29-35, `build_connector` TLS-1.3/ALPN/no-early-data at :39-70, `parse_server_name` at :74-77) — kept browser-session plumbing used by `session/options.rs:304-335`, napi `connect_variants/connect_ws_browser.rs:13-17`, and e2e `matrix/common.rs:20,53-54`. The deleted `transport/token/tests/tls/` oracles (empty/garbage PEM rejection, hostile `ServerName`, connector builds) had no replacement in the workspace; only the positive e2e path (`WssTrust::pem(&self.cert_pem)` on a generated cert) remains. Kept logic lost its hostile-input oracles; design §7.6 says replace, not discard, coverage.

### F6 — MEDIUM-LOW, OBSERVED: orphan positive test vector

`crates/net/shamir-connect/test-vectors/http_login_transcript_v1.json` survives with no consumer (its consumers, the `http_login` transcript tests, were deleted); only `test-vectors/README.md` and historical audit docs reference it. Design §7.6: "Convert positive legacy vectors into rejection fixtures."

### F7 — LOW, OBSERVED: stale comments

`scripts/ci/matrix/edges.toml:167` still says "session envelope, token-WS binding and HTTP login producers …"; `metrics_inventory.py:58` names the deleted `login_histogram.rs` (see F1).

### F8 — LOW, OBSERVED: obsolete-config rejection is correct but only partly documented

Removed top-level keys fail loudly: `Config` is `#[serde(deny_unknown_fields)]` (`boot/config.rs:96-98`), so old `tokens:` sections and `login_enumeration_hardening` produce parse errors naming the key; `kind: http` fails as an unknown `ListenerKind` variant (enum at config.rs:359-374 — `Http` removed) and the removal is documented in the module docs (`config.rs:52`) and the ops guide's "API tokens and HTTP login (removed)" section. Not documented individually: the `login_enumeration_hardening` key removal (the guide only says "obsolete configuration is rejected at startup"). Listener entries themselves do not deny unknown fields, so stale flat http-listener keys inside a `tcp`/`ws` entry are silently ignored — pre-existing flatten tolerance, unchanged by this range. The dropped `read_only` field was launcher-internal (`ListenerEnv`), never a config key — no compatibility impact.

### F9 — LOW, OBSERVED: shell grammar keeps `AuthKind::HttpLogin` for a protocol that no longer exists

`shell/parser/grammar.rs:24-31` removed `Token` (correct) but keeps `HttpLogin`/`Browser`, both rejected with `ShellError::Deferred` ("browser profile and HTTP login are deferred", `shell/output.rs:225,154`). Pre-existing behavior, unchanged; but `http-login` now names a protocol deleted from the server. Cosmetic-only.

## Checked and correct (kept behavior) — OBSERVED unless noted

- Typed refusal of the four surviving token-admin wire ops: `handler/core.rs:749-758` maps `CreateApiToken|ListApiTokens|RevokeApiToken|RevokeUserTokens` to `db_error_response("not_supported", …)`; `repo_admin/support/wire_faults.rs:38` maps that string to `WireFaultCode::UnsupportedOperation` (code 9), and the message is never carried on the wire (wire_faults.rs:173-190, free text only in the server warn log — no token material anywhere). New oracle `tests/misc/invalid_request_tests.rs:259-300` asserts both the typed code and the label for all four ops.
- Session rate limiting intact: `shamir-connect/src/server/state/session.rs:186` (`post_auth_bucket`), `:374` (`check_post_auth_rate_limit`); `admission.rs` change is comment-only.
- ServerMeta: legacy `token_key` rows are silently ignored with an in-code comment (`engine/server_meta.rs`, hunk at `open()`/`else` branch: "Legacy `token_key` rows … IGNORED silently"); the old 32-byte validation is gone, so corrupt leftovers cannot fail boot. `http_login_listener_id:` meta keys are never read (prefix const removed).
- Old `api_tokens` keyspace: nothing opens or scans it (boot creates exactly the 7 durable stores — cross-checked against the tightened e2e budget list `tests/internals/online_backup/shutdown_budgets.rs:38-52`); `api_tokens` remains a reserved data-root name (`shamir-db/src/shamir_db/shamir_db/catalog/reserved_db_names.rs:15`), and the ops guide keeps it in the reserved list.
- Strict decode preserved and re-homed: `sync/connection/support/strict_decode.rs` (renamed from `token_ws/strict_decode.rs`, 13 lines changed) with `decode_strict` + `is_resume_init_frame`; callers re-exported `pub(crate)` in `connection/mod.rs`; the trailing-byte mutation oracles were retargeted, not deleted (`resume/tests/trailing_byte_tests.rs` modified, mutation-sensitivity doc intact at strict_decode.rs:47-64).
- Close reasons re-homed: `sync/framer.rs:97-105` `close_reason` keeps 1000/1002/1003/1009/1013/4003; token-only 4000–4014 codes removed; `FramerError::ws_close_code`/`CloseIntent` intact.
- Shutdown budgets tightened, not weakened: e2e `shutdown_budgets.rs` store list 8 → 7 (`api_tokens` removed), `TOTAL_BUDGET_MIB = 7*64 + 16 + 32 + 16` — a strictly smaller ceiling.
- Service/monitoring HTTP endpoints survive: `shamir-server-security/src/security/observability/mod.rs` still serves axum routes and now builds `PrometheusBuilder` directly (login_histogram buckets dropped); `tests/misc/audit_log/observability_http.rs` changed only its Config construction.
- Browser-profile session WSS survives: `crates/net/shamir-transport-ws` untouched by the range (empty `git diff --stat`), serves `/shamir/v1/browser`; the launcher keeps ws/tcp/ipc spawn paths (`listeners.rs` diff removes only token/REST wiring; `BootGuard` still used at `launch.rs:47,172`; tokio-util `rt` feature added for the task-tracker semantics the deleted crate used to unify, commit `d67cf6bc`).
- Shell connect is session-only: new `shell/connect/client.rs` (`SessionClient` over `shamir_client::Client`), `connect/token.rs` deleted, `connect token` grammar mode gone; the catalogue-output token-reflection hook is now a documented no-op (client.rs:22-27).
- Dependency hygiene: `shamir-client` dropped hyper/hyper-util/http-body-util; `shamir-server-security` dropped transport-http/transport-ws/tokio-tungstenite/tunables/serde_json/bytes/dashmap/captrack; `shamir-client-node` moved rmp-serde to dev-deps and dropped serde `derive` (remaining use is the `serde::Serialize` bound only, `src/lib.rs:155`); `Cargo.lock` has zero `shamir-transport-http` entries.
- napi surface clean: no token mentions in `native/index.d.ts`, `native/index.js`, `js/wrapper.d.ts`, `js/wrapper.js`.
- Docs: ops guide gained the "API tokens and HTTP login (removed)" section (removed listener example, token metric rows, offline CLI rules; documents session-only auth, silent ignore of old `api_tokens`/`token_key`, REST pending task #2307); `SECURITY_MODEL.md` threat rows rewritten session-only; `CLIENT_BROWSER.md` rewritten to the session WSS; `AGENTS.md`/`CLAUDE.md` updated to 41 crates with the net-group table corrected; the wire removal register retired the `http-header-knob` selector row (`named_surface.txt`, selector count 9 → 8).
- Test manifests coherent after deletions (`handshake/tests/mod.rs`, `mux/hostile_input/mod.rs`, `tests/wire/mod.rs` reference no removed modules); `error.rs` dropped `ClientError::Http`/`InvalidToken` + `http_code_suffix` coherently.

## Deleted test files — subject verdicts

Removed-behavior subjects, deletion correct: client `handshake/tests/bearer_tests.rs`, `handshake/tests/hostile_input.rs` (login_wire/bearer decoders), `handshake/tests/login/*`, `session/token/tests/*` (api_token/client/filter/refusal/ws_raw — raw framing + `WsPeerClose` dropped), `session/mux/hostile_input/status_tests.rs` (`token/status.rs` decoders), `api/hostile_peer/token_retry_after.rs`, `transport/token/tests/*` (token transport; EXCEPT the tls/ subset — see F5), `tests/wire/token_admin*_tests.rs` (server-side oracle added instead), e2e `matrix/token/*`, server `token_cli/tests/*`, `tokens_config_tests.rs`, `http_listener_tests.rs`, `login_listener_tests.rs`, `rest_executor_tests.rs`, `token_key_tests.rs`, `token_loop_tests.rs`, `token_subset.rs`, `profile_probes.rs` (token-profile probes + `SHAMIR_SHELL_TOKEN`), `server_perimeter.rs` (server-side token REST/WSS refusals), `token_deadlines.rs`, e2e `http_login/`, `http_rest/`, `http_ws/`, `token_matrix/`, sync `token_ws/tests/*` (token loop). Two partial-subject exceptions are called out above: `close_cause_tests.rs` (F4) and `transport/token/tests/tls/` (F5). No kept-behavior assertion was found weakened in any modified test file (numstat scan of all modified test paths + diff read; the only removals were token fixtures/refusals such as `token_read_only`, `not_supported_over_rest`).

## Config & persisted-data compatibility (owner questions answered)

1. Existing data dir with `api_tokens` store: ignored — never opened, never scanned, never rejected; the directory stays on disk; documented in the ops guide and in code (`server_meta.rs` comment). Corrupt `token_key` leftovers cannot fail boot (validation removed with the reader).
2. Existing config with `kind: http` listener: typed parse error (unknown `ListenerKind` variant), documented at `boot/config.rs:52` and in the ops guide.
3. Existing config with `tokens:` section or `login_enumeration_hardening`: typed parse error via `deny_unknown_fields` (config.rs:96-98), key named in the serde message; the specific keys are not enumerated in the docs (F8).

## Not verifiable without build/test (read-only lane)

Compile/clippy/fmt/test outcomes for the merged head (stated by the integration premise to be green on the touched crates — not verified here, and F1 already shows one CI gate red). Runtime boot against a real pre-removal data directory (analysis is source-only; the ignore-path is code-verified, not executed). Actual `/metrics` output after the login-histogram removal. The TS-package and napi build artifacts.

## Gates the orchestrator must run

`shamir-server`, `shamir-server-security`, `shamir-sync`, `shamir-connect`, `shamir-client`, `shamir-client-node`, `shamir-e2e` (clippy -D warnings --all-targets, fmt, check) + the Python helper tests (F1 will be red until F1/F6/F7 are fixed) + `python -I scripts/ci/check_layout.py`. `lanegate` was not applicable to this lane: the write set is one markdown file under `docs/` (excluded from the layout rules), no Rust file was created or modified.

## Errata from the independent check of this report (orchestrator, 2026-12-20)

An independent reviewer rejected the report as first delivered; the findings above stand EXCEPT these corrections:

1. F4 is wrong. Before the removal, `WsPeerClose` was built only for raw framing (`WsFraming::Raw`); both kept dialers use prefixed framing, where a Close frame was end-of-stream before and after. No session close code was demoted and the deleted oracle's subject did not survive. The real residue is only the dead `CloseCause::PeerClosed` variant (`error.rs`), LOW; "restore the mapping" is the wrong fix.
2. F8, config answer 3: `login_enumeration_hardening` is silently ignored, not a typed error, because `SecurityConfig` has no `deny_unknown_fields` (only the top-level `Config` has it).
3. F8, "flatten tolerance unchanged" is wrong: before the removal `validate_listener_http_fields` rejected HTTP-only keys on tcp/ws/unix listeners and two tests pinned it; now `ListenerConfig` ignores them silently. This contradicts design section 7.3 and `guide/07-operations.md` ("obsolete configuration is rejected at startup"). Follow-up task: reject them with a typed error.
4. F3: `crates/client/shamir-client-ts` has no token export and no diff; what still targets token APIs is the repository-root `tests/e2e/**` tree (`21-connection-matrix.test.js`, `helpers/matrix-server.js:131-142` with two `kind: http` listeners with `login:`).
