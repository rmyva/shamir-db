Lane CIFIX (numeric cutover candidate, CI loop): the full-tier CI of PR 711 (base: this worktree = candidate branch numeric-cutover-int-2210) failed the Ubuntu job `cargo test integration` with the tests listed at the end. The candidate wire is numeric-only: the session envelope is a positional array (request [0, sid bin, rid, req bin], response [1, rid, res bin], error [2, rid or nil, string], push [3, payload]; see crates/net/shamir-connect/src/common/messages/envelope.rs and its tests), DB bodies are numeric (wire_encode/wire_decode in shamir-query-types), service replies are typed records (TypedReply), subscription grants are the numeric SubscriptionResultValue tags. For EACH failure decide from the code whether the TEST is stale (fix it to the real contract, keeping the assertion's meaning: never weaken, delete, skip or #[ignore] a test) or PRODUCTION is wrong (fix production and say so in the report). You cannot run tests: trace by reading the production path and the test as the runner would; fix the whole class, not only the first line (other tests of the same helper fail the same way). Keep every file under 1000 lines and every folder at 7 entries (new files go into a subfolder module); never move or delete files (write the corrected file in place or a new one and name any old path to remove). rustfmt --edition 2021 every changed Rust file; python -I scripts/ci/check_layout.py. The orchestrator gates the crates you touch with clippy -D warnings --all-targets (shamir-e2e, shamir-server, shamir-connect, shamir-client, shamir-server-security): re-read every touched file as the compiler would (imports first, lost imports are the most frequent error). Budget 75 minutes. Report max 14 lines: for each test group stale-test or production-bug, files changed, exit codes of your checks, tests you could not resolve and why.

LANE-SPECIFIC FACTS AND FAILURES:
These fail because tests still expect the old NAMED outer envelope or decode a reply as a MAP: expected bytes [130,163,'rid',...] vs actual [147,1,1,196,1,0] (a positional response), 'not a map header: 0x93', 'invalid type: sequence, expected a map', 'seed must be a fixmap, got 0x94', 'envelope decode: invalid array' on a wrong-sid test, 'numeric envelope length 40 vs 51'. Find the SHARED helpers that build/parse envelopes in crates/devtools/shamir-e2e/tests, crates/server/shamir-server/tests/e2e/http_ws (session_loop.rs:115, revocation.rs:116) and crates/net/shamir-connect/tests, fix them once for the positional form, then re-check every test of the list (including the legacy/named-control tests: a NAMED request to the numeric-only server is refused with the numeric error envelope; assert that). The test numeric_public_client_strict_reader_refuses_legacy_grant failed at subscription.rs:556 because the strict reader ACCEPTED a legacy named grant map: decide whether production (the strict reader must refuse it) or the test (the fixture) is wrong.

=== CI failures (test, panic site, message; paths repo-relative) ===
## shamir-connect::integration fuzz_connect::deep_nesting_is_typed_error
thread 'fuzz_connect::deep_nesting_is_typed_error' (46104) panicked at crates/net/shamir-connect/tests/auth/fuzz_connect.rs:441:5:
   seed must be a fixmap, got 0x94
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-connect::integration integration_session::request_envelope_view_rejects_wrong_session_id_length
thread 'integration_session::request_envelope_view_rejects_wrong_session_id_length' (46499) panicked at crates/net/shamir-connect/tests/auth/../session/integration_session.rs:492:58:
   called `Result::unwrap()` on an `Err` value: Encoding("envelope decode: invalid array")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix numeric::legacy::legacy_named_reply::captured_named_fixture_gets_legacy_named_reply
thread 'tokio-rt-worker' (54879) panicked at crates/devtools/shamir-e2e/tests/matrix/numeric/../legacy/legacy_named_reply.rs:30:5:
   assertion `left == right` failed: legacy named reply envelope bytes for rid 1
   left: [147, 1, 1, 196, 46, 129, 14, 130, 0, 175, 105, 110, 118, 97, 108, 105, 100, 95, 114, 101, 113, 117, 101, 115, 116, 1, 184, 110, 117, 109, 101, 114, 105, 99, 32, 114, 101, 113, 117, 101, 115, 116, 32, 114, 101, 113, 117, 105, 114, 101, 100]
   right: [130, 163, 114, 105, 100, 1, 163, 114, 101, 115, 196, 11, 129, 164, 107, 105, 110, 100, 164, 112, 111, 110, 103]
## shamir-e2e::matrix numeric::legacy::mixed_codec_one_connection::named_and_numeric_interleaved_on_one_connection_no_codec_leak
thread 'tokio-rt-worker' (54980) panicked at crates/devtools/shamir-e2e/tests/matrix/numeric/../legacy/mixed_codec_one_connection.rs:33:5:
   assertion `left == right` failed: reply 1 classified as Named
   left: Ok(Numeric)
   right: Ok(Named)
## shamir-e2e::matrix numeric::native::raw_native_ws_wire_ping_pong_and_refusals_byte_exact
thread 'tokio-rt-worker' (55186) panicked at crates/devtools/shamir-e2e/tests/matrix/numeric/native.rs:104:5:
   assertion `left == right` failed: reply envelope bytes for rid 1
   left: [147, 1, 1, 196, 1, 0]
   right: [130, 163, 114, 105, 100, 1, 163, 114, 101, 115, 196, 1, 0]
## shamir-e2e::matrix numeric::native::raw_plain_tcp_native_wire_ping_pong_and_refusals_byte_exact
thread 'tokio-rt-worker' (55224) panicked at crates/devtools/shamir-e2e/tests/matrix/numeric/native.rs:104:5:
   assertion `left == right` failed: reply envelope bytes for rid 1
   left: [147, 1, 1, 196, 1, 0]
   right: [130, 163, 114, 105, 100, 1, 163, 114, 101, 115, 196, 1, 0]
## shamir-e2e::matrix numeric::subscription::numeric_public_client_strict_reader_refuses_legacy_grant
thread 'numeric::subscription::numeric_public_client_strict_reader_refuses_legacy_grant' (55405) panicked at crates/devtools/shamir-e2e/tests/matrix/numeric/subscription.rs:556:6:
   strict numeric reader refuses the retired named grant: BatchResponse { id: Str("sub-req"), results: {"sub": QueryResult { receipt: None, records: [], stats: None, pagination: None, value: Some(Map({"subscription_grant": Bool(true), "sources_count": Int(1), "sub": Int(1)})), explain: None, skipped: f
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix numeric::subscription::raw_mixed_named_and_numeric_profiles_stay_immutable
thread 'tokio-rt-worker' (55669) panicked at crates/devtools/shamir-e2e/tests/matrix/numeric/subscription.rs:596:55:
   numeric ping ack: "not a map header: 0x93"
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix numeric::subscription::raw_named_subscribe_mutation_ready_and_unsubscribe_bytes_pinned
thread 'tokio-rt-worker' (55788) panicked at crates/devtools/shamir-e2e/tests/matrix/numeric/subscription.rs:162:55:
   subscribe ack: "not a map header: 0x93"
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix numeric::subscription::raw_numeric_subscribe_on_default_off_server_is_legacy_named
thread 'tokio-rt-worker' (55749) panicked at crates/devtools/shamir-e2e/tests/matrix/numeric/subscription.rs:427:55:
   numeric subscribe ack: "not a map header: 0x93"
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-e2e::matrix session::numeric_resume::raw_plain_resume_first_post_resume_request_is_numeric_bytes
thread 'tokio-rt-worker' (56305) panicked at crates/devtools/shamir-e2e/tests/matrix/session/numeric_resume.rs:507:5:
   assertion `left == right` failed: reply envelope bytes for rid 1
   left: [147, 1, 1, 196, 1, 0]
   right: [130, 163, 114, 105, 100, 1, 163, 114, 101, 115, 196, 1, 0]
## shamir-e2e::matrix token::ws::numeric::token_ws_numeric_ping_named_control_invalid_and_unclassifiable
thread 'token::ws::numeric::token_ws_numeric_ping_named_control_invalid_and_unclassifiable' (58243) panicked at crates/devtools/shamir-e2e/tests/matrix/token/ws/numeric.rs:300:5:
   assertion `left == right` failed: numeric ping reply envelope, byte for byte
   left: [147, 1, 1, 196, 1, 0]
   right: [130, 163, 114, 105, 100, 1, 163, 114, 101, 115, 196, 1, 0]
## shamir-e2e::matrix token::ws::numeric::token_ws_public_connect_sets_codec_on_the_session
thread 'token::ws::numeric::token_ws_public_connect_sets_codec_on_the_session' (58490) panicked at crates/devtools/shamir-e2e/tests/matrix/token/ws/numeric.rs:560:9:
   assertion `left == right` failed: numeric envelope length
   left: 40
   right: 51
## shamir-server::e2e http_ws::native::http_ws_native_group
thread 'http_ws::native::http_ws_native_group' (78350) panicked at crates/server/shamir-server/tests/e2e/http_ws/session_loop.rs:115:39:
   raw response map: Syntax("invalid type: sequence, expected a map")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e http_ws::revocation::http_ws_revocation_expiry_group
thread 'http_ws::revocation::http_ws_revocation_expiry_group' (78423) panicked at crates/server/shamir-server/tests/e2e/http_ws/revocation.rs:116:43:
   binary WebSocket map: Syntax("invalid type: sequence, expected a map")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e http_ws::shutdown::http_ws_shutdown_group
thread 'http_ws::shutdown::http_ws_shutdown_group' (78498) panicked at crates/server/shamir-server/tests/e2e/http_ws/session_loop.rs:115:39:
   raw response map: Syntax("invalid type: sequence, expected a map")
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
