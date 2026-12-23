Lane CIFIX (numeric cutover candidate, CI loop): the full-tier CI of PR 711 (base: this worktree = candidate branch numeric-cutover-int-2210) failed the Ubuntu job `cargo test integration` with the tests listed at the end. The candidate wire is numeric-only: the session envelope is a positional array (request [0, sid bin, rid, req bin], response [1, rid, res bin], error [2, rid or nil, string], push [3, payload]; see crates/net/shamir-connect/src/common/messages/envelope.rs and its tests), DB bodies are numeric (wire_encode/wire_decode in shamir-query-types), service replies are typed records (TypedReply), subscription grants are the numeric SubscriptionResultValue tags. For EACH failure decide from the code whether the TEST is stale (fix it to the real contract, keeping the assertion's meaning: never weaken, delete, skip or #[ignore] a test) or PRODUCTION is wrong (fix production and say so in the report). You cannot run tests: trace by reading the production path and the test as the runner would; fix the whole class, not only the first line (other tests of the same helper fail the same way). Keep every file under 1000 lines and every folder at 7 entries (new files go into a subfolder module); never move or delete files (write the corrected file in place or a new one and name any old path to remove). rustfmt --edition 2021 every changed Rust file; python -I scripts/ci/check_layout.py. The orchestrator gates the crates you touch with clippy -D warnings --all-targets (shamir-e2e, shamir-server, shamir-connect, shamir-client, shamir-server-security): re-read every touched file as the compiler would (imports first, lost imports are the most frequent error). Budget 75 minutes. Report max 14 lines: for each test group stale-test or production-bug, files changed, exit codes of your checks, tests you could not resolve and why.

LANE-SPECIFIC FACTS AND FAILURES:
All eight tests fail in crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:147: decode response: Decode(Syntax(invalid type: integer 9, expected a string)). The helper (changed by the previous lane to wire_decode::<DbResponse>) decodes the numeric response whose QueryResult.value carries the numeric grant (SubscriptionResultValue tag 9); something in the decode path still expects a NAMED string key. Find which type in the response decode is named (read shamir-query-types QueryResult/BatchResponse value types and the production client reader of grants: crates/client/shamir-client/src/client/subscription/grant_reader.rs) and fix the helper to use the same strict numeric reader the production client uses (or fix production if the type is wrong).

=== CI failures (test, panic site, message; paths repo-relative) ===
## shamir-server::e2e subscriptions_e2e::acl::crit5_acl_authorized_table_still_delivers
thread 'subscriptions_e2e::acl::crit5_acl_authorized_table_still_delivers' (80201) panicked at crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:147:24:
   decode response: Decode(Syntax("invalid type: integer `9`, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e subscriptions_e2e::acl::crit5_preflight_refusal_precedes_batch_writes_and_is_indistinguishable
thread 'subscriptions_e2e::acl::crit5_preflight_refusal_precedes_batch_writes_and_is_indistinguishable' (80265) panicked at crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:
   decode response: Decode(Syntax("invalid type: integer `9`, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e subscriptions_e2e::basics::basic_subscribe_yields_event_on_insert
thread 'subscriptions_e2e::basics::basic_subscribe_yields_event_on_insert' (80273) panicked at crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:147:24:
   decode response: Decode(Syntax("invalid type: integer `9`, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e subscriptions_e2e::basics::filter_drops_unmatched_events
thread 'subscriptions_e2e::basics::filter_drops_unmatched_events' (80283) panicked at crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:147:24:
   decode response: Decode(Syntax("invalid type: integer `9`, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e subscriptions_e2e::macro_filter::subscribe_via_macro
thread 'subscriptions_e2e::macro_filter::subscribe_via_macro' (80306) panicked at crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:147:24:
   decode response: Decode(Syntax("invalid type: integer `9`, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e subscriptions_e2e::macro_filter::value_filter_on_put_is_respected
thread 'subscriptions_e2e::macro_filter::value_filter_on_put_is_respected' (80312) panicked at crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:147:24:
   decode response: Decode(Syntax("invalid type: integer `9`, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e subscriptions_e2e::routing::two_subscriptions_in_one_batch
thread 'subscriptions_e2e::routing::two_subscriptions_in_one_batch' (80321) panicked at crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:147:24:
   decode response: Decode(Syntax("invalid type: integer `9`, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## shamir-server::e2e subscriptions_e2e::routing::unsubscribe_stops_push
thread 'subscriptions_e2e::routing::unsubscribe_stops_push' (80331) panicked at crates/server/shamir-server/tests/e2e/transport/subscriptions_e2e/common.rs:147:24:
   decode response: Decode(Syntax("invalid type: integer `9`, expected a string"))
   at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5
## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
