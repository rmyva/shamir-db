# 343 - TS-CLIENT-DEFECTS-B (task #2149, findings 4-6): typed refusals for malformed frames in the client, resume and SCRAM

Strategy: one rush executor, own worktree and branch `fix-tsdispatch-2149`, based on `fuzz-tsdispatch-2190` (test-only lane, PR 292; its seven `red_*` tests are the acceptance tests). The orchestrator gates, commits, pushes to the fork and reads CI (TypeScript is verified only in the full tier; the orchestrator adds the `[ci full]` marker).

Owner decision 2026-12-08: fix the defects.

Findings to verify and fix (`crates/client/shamir-client-ts/src`):
1. `core/client/client.ts` about lines 275-286 and 311-328: a `null` frame hangs the read loop (the request never completes; `TypeError` reading `rid` of null), and a response without a string `kind` is delivered to the caller unchecked. Validate the decoded frame shape once, at the read loop, and fail the matching request (or the connection, if no request can be matched) with a typed `ShamirDbError`; the loop must keep running or close cleanly, never hang.
2. `core/protocol/session/resume.ts` about lines 137-175: `resume_ok` without `expiry` or with a fractional `expiry` throws `TypeError`/`RangeError`, and a nil frame throws `TypeError`: refuse with a typed error.
3. `core/protocol/protocol.ts` about lines 147-149 and 188-218: a `null` SCRAM challenge and a `null` `auth_ok` throw `TypeError`: refuse with a typed error.
4. All seven `red_*` tests become plain tests. Library MessagePack refusals (`DecodeError`, `RangeError` with `Insufficient data`, `Extra N of M byte(s)`, `Offset is outside the bounds of the DataView`) already count as typed (lane convention), do not wrap them twice. Valid frames behave exactly as before. Read every edited file once more for type errors (`tsc` strict) since nothing compiles locally.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
