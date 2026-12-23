Lane CIFIX (numeric cutover candidate, CI loop): the full-tier CI of PR 711 (base: this worktree = candidate branch numeric-cutover-int-2210) failed the Ubuntu job `cargo test integration` with the tests listed at the end. The candidate wire is numeric-only: the session envelope is a positional array (request [0, sid bin, rid, req bin], response [1, rid, res bin], error [2, rid or nil, string], push [3, payload]; see crates/net/shamir-connect/src/common/messages/envelope.rs and its tests), DB bodies are numeric (wire_encode/wire_decode in shamir-query-types), service replies are typed records (TypedReply), subscription grants are the numeric SubscriptionResultValue tags. For EACH failure decide from the code whether the TEST is stale (fix it to the real contract, keeping the assertion's meaning: never weaken, delete, skip or #[ignore] a test) or PRODUCTION is wrong (fix production and say so in the report). You cannot run tests: trace by reading the production path and the test as the runner would; fix the whole class, not only the first line (other tests of the same helper fail the same way). Keep every file under 1000 lines and every folder at 7 entries (new files go into a subfolder module); never move or delete files (write the corrected file in place or a new one and name any old path to remove). rustfmt --edition 2021 every changed Rust file; python -I scripts/ci/check_layout.py. The orchestrator gates the crates you touch with clippy -D warnings --all-targets (shamir-e2e, shamir-server, shamir-connect, shamir-client, shamir-server-security): re-read every touched file as the compiler would (imports first, lost imports are the most frequent error). Budget 75 minutes. Report max 14 lines: for each test group stale-test or production-bug, files changed, exit codes of your checks, tests you could not resolve and why.

LANE-SPECIFIC FACTS AND FAILURES:
These fail with Db{code:invalid_request,...} from the token REST/login paths, exit 5 from every shell token command (the R7 mystery: these 10 shell tests share the same cause, the shell speaks the token REST client), and 'numeric request required' on the browser WS legacy-default client. Trace: client token HTTP connection (crates/client/shamir-client/src/client/transport/token/http_conn.rs and the session options: the token default codec was already changed to numeric), the REST executor (crates/server/shamir-server-security/src/security/perimeter/http_rest/executor.rs and gate: body sniff, codec dispatch, preflight), what bytes the client really sends for ping and batch and what the server accepts; find the real mismatch (this is a likely PRODUCTION defect, it breaks 20+ tests at once) and fix it at the cause. The browser-WS ping tests use a client that still sends a NAMED request: the option default of that client path must be numeric (named is removed). revoke_race.rs:224 expects 401 for the in-flight request after revoke but gets 200: check whether that follows from the same envelope/body mismatch or is a real ordering defect.

=== CI failures (test, panic site, message; paths repo-relative) ===
## shamir-e2e::matrix browser::ws_browser_resume::resume_over_browser_ws_after_a_browser_ws_session
thread 'browser::ws_browser_resume::resume_over_browser_ws_after_a_browser_ws_session' (54652) panicked at crates/devtools/shamir-e2e/tests/matrix/common.rs:291:25:
   ping: Db { code: "invalid_request", message: "numeric request required" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix browser::ws_browser_session::session_over_browser_ws_runs_a_batch
thread 'browser::ws_browser_session::session_over_browser_ws_runs_a_batch' (54824) panicked at crates/devtools/shamir-e2e/tests/matrix/common.rs:291:25:
   ping: Db { code: "invalid_request", message: "numeric request required" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix session::numeric_resume::numeric_browser_ws_ping_and_batch_equality_with_named_control
thread 'session::numeric_resume::numeric_browser_ws_ping_and_batch_equality_with_named_control' (55938) panicked at crates/devtools/shamir-e2e/tests/matrix/session/numeric_resume.rs:250:10:
   named browser ping control: Db { code: "invalid_request", message: "numeric request required" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::http::numeric::rest_numeric_public_client_batch_matches_itself
thread 'token::http::numeric::rest_numeric_public_client_batch_matches_itself' (56723) panicked at crates/devtools/shamir-e2e/tests/matrix/token/http/numeric.rs:155:10:
   seed batch: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::http::numeric::rest_numeric_subscribe_and_unsubscribe_posts_are_refused_400
thread 'token::http::numeric::rest_numeric_subscribe_and_unsubscribe_posts_are_refused_400' (56812) panicked at crates/devtools/shamir-e2e/tests/matrix/token/http/numeric.rs:309:10:
   read batch: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::http::numeric::rest_typed_ping_controls_return_pong_under_numeric_codec
thread 'token::http::numeric::rest_typed_ping_controls_return_pong_under_numeric_codec' (56946) panicked at crates/devtools/shamir-e2e/tests/matrix/token/http/numeric.rs:130:10:
   numeric typed ping request: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::http::token_execute_over_tls_creates_writes_and_reads
thread 'token::http::token_execute_over_tls_creates_writes_and_reads' (57102) panicked at crates/devtools/shamir-e2e/tests/matrix/token/http.rs:15:10:
   insert row: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::http::token_ping_over_tls
thread 'token::http::token_ping_over_tls' (57137) panicked at crates/devtools/shamir-e2e/tests/matrix/token/http.rs:38:25:
   ping: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::http::token_plain_loopback_listener_serves_ping_and_execute
thread 'token::http::token_plain_loopback_listener_serves_ping_and_execute' (57161) panicked at crates/devtools/shamir-e2e/tests/matrix/token/http.rs:119:25:
   ping: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::http::token_read_only_write_is_denied_but_read_works
thread 'token::http::token_read_only_write_is_denied_but_read_works' (57268) panicked at crates/devtools/shamir-e2e/tests/matrix/token/http.rs:15:10:
   insert row: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::http::token_transaction_request_is_refused_locally
thread 'token::http::token_transaction_request_is_refused_locally' (57425) panicked at crates/devtools/shamir-e2e/tests/matrix/token/http.rs:110:25:
   client still usable: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::login::login_over_plain_loopback_works
thread 'token::login::login_over_plain_loopback_works' (57609) panicked at crates/devtools/shamir-e2e/tests/matrix/token/login.rs:27:25:
   ping over REST: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::login::login_over_tls_returns_token_usable_for_rest_and_ws
thread 'token::login::login_over_tls_returns_token_usable_for_rest_and_ws' (57694) panicked at crates/devtools/shamir-e2e/tests/matrix/token/login.rs:27:25:
   ping over REST: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix token::login::login_read_write_allowed_when_flag_set
thread 'token::login::login_read_write_allowed_when_flag_set' (57784) panicked at crates/devtools/shamir-e2e/tests/matrix/token/login.rs:27:25:
   ping over REST: Db { code: "invalid_request", message: "invalid_request" }
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::admin shell_tests::maintenance_migrations::schema_migration_status_reports_an_applied_migration
thread 'shell_tests::maintenance_migrations::schema_migration_status_reports_an_applied_migration' (72608) panicked at crates/server/shamir-server/tests/admin/shell/state_data/common.rs:74:5:
   assertion `left == right` failed: shell command failed: exit 5, stderr:
   left: 5
   right: 0
## shamir-server::admin shell_tests::maintenance_versions::identity_mismatch_is_not_an_empty_journal
thread 'shell_tests::maintenance_versions::identity_mismatch_is_not_an_empty_journal' (72728) panicked at crates/server/shamir-server/tests/admin/shell/state_data/common.rs:74:5:
   assertion `left == right` failed: shell command failed: exit 5, stderr:
   left: 5
   right: 0
## shamir-server::admin shell_tests::refusals::shell_token_commands_outside_subset_never_dial
thread 'shell_tests::refusals::shell_token_commands_outside_subset_never_dial' (73965) panicked at crates/server/shamir-server/tests/admin/shell/secure/refusals.rs:320:9:
   assertion `left == right` failed: https positive control failed
   left: 5
   right: 0
## shamir-server::admin shell_tests::secure_transports::listeners::shell_secure_https_and_token_wss_catalogue
thread 'shell_tests::secure_transports::listeners::shell_secure_https_and_token_wss_catalogue' (74081) panicked at crates/server/shamir-server/tests/admin/shell/secure_transports/capture.rs:239:5:
   assertion `left == right` failed: connect: expected success; stderr:
   left: 5
   right: 0
## shamir-server::admin shell_tests::secure_transports::listeners::shell_token_db_list_requires_unscoped_token_with_root_list
thread 'shell_tests::secure_transports::listeners::shell_token_db_list_requires_unscoped_token_with_root_list' (74342) panicked at crates/server/shamir-server/tests/admin/shell/secure_transports/captu
   assertion `left == right` failed: ping: expected success; stderr:
   left: 5
   right: 0
## shamir-server::admin shell_tests::secure_transports::misclassified::shell_token_wss_rest_only_token_channel_denied
thread 'shell_tests::secure_transports::misclassified::shell_token_wss_rest_only_token_channel_denied' (74476) panicked at crates/server/shamir-server/tests/admin/shell/secure_transports/capture.rs:23
   assertion `left == right` failed: connect: expected success; stderr:
   left: 5
   right: 0
## shamir-server::admin shell_tests::secure_transports::profile_probes::shell_token_env_var_used_by_token_transport_only
thread 'shell_tests::secure_transports::profile_probes::shell_token_env_var_used_by_token_transport_only' (74533) panicked at crates/server/shamir-server/tests/admin/shell/secure_transports/capture.rs
   assertion `left == right` failed: connect: expected success; stderr:
   left: 5
   right: 0
## shamir-server::admin shell_tests::state_data_token_subset::token_data_head_credential_reflection_fails_closed
thread 'shell_tests::state_data_token_subset::token_data_head_credential_reflection_fails_closed' (75118) panicked at crates/server/shamir-server/tests/admin/shell/state_data/token_subset.rs:310:5:
   assertion `left == right` failed: token positive control failed
   left: 5
   right: 0
## shamir-server::admin shell_tests::state_data_token_subset::token_database_read_table_unavailable
thread 'shell_tests::state_data_token_subset::token_database_read_table_unavailable' (75156) panicked at crates/server/shamir-server/tests/admin/shell/state_data/common.rs:74:5:
   assertion `left == right` failed: shell command failed: exit 5, stderr:
   left: 5
   right: 0
## shamir-server::admin shell_tests::state_data_token_subset::token_subset_zero_dial_proven_by_relay_counter
thread 'shell_tests::state_data_token_subset::token_subset_zero_dial_proven_by_relay_counter' (75196) panicked at crates/server/shamir-server/tests/admin/shell/state_data/token_subset.rs:86:9:
   assertion `left == right` failed: https positive control failed
   left: 5
   right: 0
## shamir-server::e2e token_matrix::gaps::revoke_race::rest_and_websocket_revoke_race_is_deterministic
thread 'tokio-rt-worker' (81718) panicked at crates/server/shamir-server/tests/e2e/token_matrix/gaps/revoke_race.rs:224:9:
   assertion `left == right` failed: in-flight request must be unauthorized after revoke
   left: 200
   right: 401
## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
