NUMERIC CUTOVER - TEST FIXTURE MIGRATION (tasks #2280, #2031; owner decisions 2026-12-14: only the compact numeric wire exists, the named wire is deleted, SDK consumers never see numbers: the public APIs keep names and builders and the SDK maps names to numbers).

Context. Your base `numeric-cutover-int-2210` is master + the production cutover lanes: the Rust client defaults to the numeric codec (B1), the server entrances (native session, REST, token WS) accept ONLY numeric DbRequest bodies and reply numeric (B3), the shell/addon dial numeric (B6), the TS clients drop bodyCodec (B2). CI ran the tests on that tree: hundreds of tests that still SEND a named request or DECODE a reply with named serde now fail. The dominant failure texts are `decode response: Syntax("missing field `kind`")`, `missing field `op``, `invalid type: map, expected a string` and `numeric request required`: the test code speaks the retired named grammar. These are stale TEST fixtures, not production bugs; fix them.

How to work. (1) Find the SHARED helper(s) first: most failing tests go through a handful of common test helpers (a named request encoder, a named reply decoder, a fake server/frame builder). Fix the helper once to speak the numeric grammar through the production numeric writer/reader of the same crate (shamir-query-types wire preflight/codec: the numeric request lowering and `decode_db_response`-style strict readers; copy the idiom of an existing green numeric test such as the numeric dial tests), then check each remaining failing test individually. (2) A test whose SUBJECT is the retired named behaviour (named reply accepted, codec negotiation, named-vs-numeric comparison, 'legacy grant', 'mixed codec on one connection') is deleted, or turned into the strict refusal check when the refusal is observable on the current tree; say which in the report. Never weaken an assertion to make it pass, never add `#[ignore]`, never widen a bound. (3) Build every expected byte from the real encoders. (4) Do not edit production code unless a test proves a real defect: then make the narrowest fix and flag it loudly in the report. (5) Do not touch files outside your scope; list needed changes there instead.

Rules (binding): no builds, no tests, no cargo run, no npm; allowed locally only reading, `rustfmt --edition 2021` on changed `.rs` files and `python -I scripts/ci/check_layout.py` (at most 7 entries per folder, at most 1000 lines per file; new helper code goes into a new small file in the same test folder wired through the folder's manifest `mod.rs`; no inline `#[cfg(test)]` modules; imports at the top; no new `#[allow]`). Read every changed line as the compiler would (imports, privacy, moves, unused items under -D warnings, test-name clashes). No git mutation (no reset/checkout/clean/stash/restore/rm); never delete or move files (a deleted test = overwrite the file with its remaining content; if the whole file must go, empty it down to nothing useful only if its manifest line can be removed in the same change, otherwise report it).

Report (at most twelve lines): the shared helpers you fixed, how many failing tests each fix covered, tests deleted and why, rustfmt/layout exit codes, crates to gate, and what you could not verify.

YOUR SCOPE AND THE FAILING TESTS (from the CI log of the candidate; names are `crate  test-path`):
SCOPE R5: integration tests of `crates/devtools/shamir-e2e/tests` EXCEPT `matrix/numeric/**` and `matrix/legacy/**` (lane A5 owns those): token (http/ws numeric), internals (restart_race, rust_migration), matrix/browser, matrix/session and any helper they share (do not edit a helper under matrix/numeric; report it).

shamir-e2e::internals  restart_race_tests::migration_real_server_concurrent_appliers_one_gate_raw_typed_request_exactly_one_applied_event
shamir-e2e::internals  restart_race_tests::migration_real_server_concurrent_appliers_one_gate_status_preflight_exactly_one_applied_event
shamir-e2e::internals  restart_race_tests::migration_real_server_restart_same_directory_prefix_fence_repeat_and_drift
shamir-e2e::internals  rust_migration_tests::rust_migration_real_server_resume_two_applies_repeat_nothing_to_apply_drift_refused
shamir-e2e::matrix  browser::ws_browser_session::session_over_browser_ws_runs_a_batch
shamir-e2e::matrix  browser::ws_browser_resume::resume_over_browser_ws_after_a_browser_ws_session
shamir-e2e::matrix  session::numeric_resume::numeric_browser_ws_ping_and_batch_equality_with_named_control
shamir-e2e::matrix  session::numeric_resume::raw_plain_resume_first_post_resume_request_is_numeric_bytes
shamir-e2e::matrix  token::http::numeric::rest_bodyless_selector_picks_pong_bytes_and_complete_post_wins
shamir-e2e::matrix  token::http::numeric::rest_fixed_denial_controls_named_bytes_and_numeric_twin
shamir-e2e::matrix  token::http::numeric::rest_frozen_named_execute_read_and_numeric_twin_match_frozen_bytes
shamir-e2e::matrix  token::http::numeric::rest_named_subscribe_and_unsubscribe_posts_are_refused_400
shamir-e2e::matrix  token::http::numeric::rest_numeric_public_client_batch_matches_the_named_run
shamir-e2e::matrix  token::http::numeric::rest_numeric_ping_reaches_the_wire_as_numeric_and_replies_numeric_bytes
shamir-e2e::matrix  token::http::numeric::rest_numeric_subscribe_and_unsubscribe_posts_are_refused_400
shamir-e2e::matrix  token::http::numeric::rest_typed_ping_controls_return_pong_under_both_codecs
shamir-e2e::matrix  token::http::numeric::rest_unclassifiable_body_is_400_named_byte_for_byte
shamir-e2e::matrix  token::http::token_execute_over_tls_creates_writes_and_reads
shamir-e2e::matrix  token::http::token_plain_loopback_listener_serves_ping_and_execute
shamir-e2e::matrix  token::http::token_read_only_write_is_denied_but_read_works
shamir-e2e::matrix  token::login::login_over_tls_returns_token_usable_for_rest_and_ws
shamir-e2e::matrix  token::ws::numeric::token_ws_numeric_batch_matches_the_named_public_client_run
shamir-e2e::matrix  token::ws::numeric::token_ws_numeric_ping_named_control_invalid_and_unclassifiable
shamir-e2e::matrix  token::ws::numeric::token_ws_numeric_public_client_batch_matches_the_named_public_client_run
shamir-e2e::matrix  token::ws::numeric::token_ws_public_client_typed_ping_under_both_codecs
shamir-e2e::matrix  token::ws::numeric::token_ws_public_connect_sets_codec_on_the_session
shamir-e2e::matrix  token::ws::subscription::token_ws_named_subscription_lifecycle_with_pinned_request_bytes
shamir-e2e::matrix  token::ws::token_ws_execute_writes_and_reads
shamir-e2e::matrix  token::ws::token_ws_ping_over_tls
shamir-e2e::matrix  token::ws::token_ws_plain_loopback_serves_ping
shamir-e2e::matrix  token::ws::token_ws_read_only_write_is_denied
shamir-e2e::matrix  token::ws::token_ws_refuses_admin_requests_locally
shamir-e2e::matrix  token::ws::token_ws_revoked_token_closes_with_4011

SAMPLE PANICS (crate test, then message):
shamir-e2e::internals restart_race_tests::migration_real_server_concurrent_appliers_one_gate_raw_typed_request_exactly_one_applied_event
  the apply payload is a direct record, got TypedReply(SchemaMigrationApplyResult(SchemaMigrationApplyResult { protocol_version: 1, migration_id: "race-create-events", ordinal: 1, checksum: [38, 81, 43, 182, 229, 167, 58, 3

shamir-e2e::internals restart_race_tests::migration_real_server_concurrent_appliers_one_gate_status_preflight_exactly_one_applied_event
  the loser must refuse typed (NothingToApply / InProgress / PredecessorMismatch); got UnknownOutcome { attempt: UnknownApply { db: "migdb", target: SchemaMigrationTarget { database_identity: RecordId(11ABw5TY9AEVeo6DMFuxe) 

shamir-e2e::internals restart_race_tests::migration_real_server_restart_same_directory_prefix_fence_repeat_and_drift
  first apply: UnknownOutcome { attempt: UnknownApply { db: "migdb", target: SchemaMigrationTarget { database_identity: RecordId(11ABw5TwqBJueUBQSWmMA) }, migration_id: "restart-create-items", ordinal: 1, checksum: [60, 72, 90, 145, 225, 187, 

shamir-e2e::internals rust_migration_tests::rust_migration_real_server_resume_two_applies_repeat_nothing_to_apply_drift_refused
  plan: Client(Protocol("application_schema_plan named payload is not a direct record"))
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-e2e::matrix browser::ws_browser_session::session_over_browser_ws_runs_a_batch
  ping: Db { code: "invalid_request", message: "numeric request required" }
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-e2e::matrix browser::ws_browser_resume::resume_over_browser_ws_after_a_browser_ws_session
  ping: Db { code: "invalid_request", message: "numeric request required" }
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-e2e::matrix session::numeric_resume::numeric_browser_ws_ping_and_batch_equality_with_named_control
  named browser ping control: Db { code: "invalid_request", message: "numeric request required" }
    stack backtrace:
       0: __rustc::rust_begin_unwind

shamir-e2e::matrix session::numeric_resume::raw_plain_resume_first_post_resume_request_is_numeric_bytes
  assertion `left == right` failed: reply envelope bytes for rid 2
      left: [130, 163, 114, 105, 100, 2, 163, 114, 101, 115, 196, 46, 129, 14, 130, 0, 175, 105, 110, 118, 97, 108, 105, 100, 95, 114, 101, 113, 117, 101, 115, 116, 1, 184, 110, 117, 109, 1

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
