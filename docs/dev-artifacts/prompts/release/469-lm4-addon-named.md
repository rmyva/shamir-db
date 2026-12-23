# 469 - Live compatibility matrix, the napi addon: named local boundary fixture, real batch leg, runner skip fix (task #2266, under #2029)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `lm4-addon-named-2210`, based on `batch-n-2210` (the third wire batch, not yet landed; it contains the S8b napi replication-status test and the research report below). The orchestrator gates, commits and pushes. Nothing may be built or tested (no cargo, npm, node).

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-live-matrix.md` (research 463; the path keys are expanded at its top). Your lane is **lane 4** of its section 6, section 5 ("Napi and shell") is your oracle list. NAMED parts only: the addon has no numeric network dial and gets none here (an owner decision, report section 6 item 3); do not imply JS push support.

Write set: `crates/client/shamir-client-node/src/tests/error_wire.rs`, `tests/e2e/tests/03-batch-multi.test.js`, and the narrow registration-only `.skip` reporting fix in `tests/e2e/helpers/runner.js`. NOT `tests/e2e/tests/16-replication.test.js`, NOT the shell, the generated declarations, the dial or the Rust client. Check every folder's entry count (at most 7, untracked included) and the 1000-line file limit.

Deliver:
1. **Runner `.skip`.** The report found (inferred, not observed) that `tests/e2e/helpers/runner.js` supplies `test(name, fn)` WITHOUT a `.skip` member and calls the suite to register before running it, while `16-replication.test.js` (about lines 587-605) uses `test.skip(...)` as the ID 8 placeholder: that is a suite-registration failure of the nightly `node-e2e` job. Read the runner and the test, confirm or refute it from the code, and fix it narrowly: a skipped item is reported visibly as skipped and never counted as passed, no behavior change for ordinary tests. If you refute it, say so with the evidence and make no change there.
2. **Grant-only local fixture** in `error_wire.rs` (about lines 86-120): independent named input/output of the COMPLETE batch at the real FFI boundary: empty records plus the exact alias fields of a granted subscribe, a cap-refusal alias (error text, no `sub`), an unsubscribe echo, with max-id named `ff`-form (not uint64/decimal text); compare normalized bytes including map ordering and keep an independent legacy named twin. The typed-input half (feeding the frozen complete network ack through the repaired contextual reader, then encoding the local whole response) waits for the Rust client repair lane: leave it out and say so; the named-only fixture is unblocked.
3. **Real addon batch leg** in `03-batch-multi.test.js` (about lines 11-16 and 33-46): call the real addon `client.execute(db, Batch ... .build())` with a Subscribe plus an independent read; assert the named marker, `sources_count` and `sub` by alias, no fabricated records, then the explicit builder Unsubscribe and check the original id; clean up on failure. This is grant-only, NOT a JS push iterator. Pin the fallback/error Buffer versus rejected-promise behavior at the existing boundary. Queries and batches are built with the TypeScript builder.

## Hard constraints

- No dependency, version or manifest edit; no change to `16-replication.test.js`; clippy limit 7 function arguments; unused items fail `-D warnings`; strict TS/JS style of the neighbouring tests; no machine paths, secrets or credentials in any file.
- Allowed local checks only: `python -I scripts/ci/check_layout.py`, `rustfmt --edition 2021 <file>`, reading, throwaway standard-library Python. NO build, NO test.

## Report (at most twelve lines)

Files and line counts; the runner finding (confirmed or refuted with the evidence) and the fix; for each added test what it observes and the counterexample it catches; what is NOT done and why; the `rustfmt` and `check_layout.py` exit codes; CI targets (`shamir-client-node:error_wire` integration target, `node-e2e`) and the crates to gate (expected `shamir-client-node`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
