# 354 - legacy and mixed-codec compatibility probes for the dual server (task #2031 groundwork)

Strategy: one rush executor, own worktree and branch `wire-legacy-2209`, based on `wire-dict-2-integ` (tip 95550f7d1). The orchestrator gates, commits, pushes to the fork and reads CI.

## Why

The numeric wire form is rolled out server first: the server accepts both the named and the numeric body, the client default stays named. Before any strictness or rollback rehearsal there must be a permanent fixture proving the compatibility window works. Required behaviour (design: `docs/dev-artifacts/design/wire-keyword-dictionary.md` around lines 111 to 133 and `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md` around lines 98 to 157 and 263 to 299): the complete inner body is classified once, one matching decoder runs, and the reply is encoded with the codec of the request; there is no retry under the other decoder and no codec borrowed from a handshake.

## What to deliver

1. A focused test set under `crates/devtools/shamir-e2e/tests/matrix/` (read the folder first: it may be near the 7-entry limit, then add a subfolder) and its manifest wiring. Tests boot the real server the way the neighbouring matrix tests do:
   a. a CAPTURED old named client body (a byte fixture committed under the test folder, produced by the named encoder as it is today) gets its legacy named reply on the dual server;
   b. named and numeric operations interleaved on ONE connection do not leak a codec from one message to the next (assert decoded payload, not only status);
   c. a numeric body sent to the dual server gets a numeric reply, and an error reply of a numeric request is classified as the design says (assert the error code, not only that something failed);
   d. keep the fixture file named so that the later strict-refusal and rollback rehearsal reuses it unchanged.
2. Do NOT change production defaults, codec modules, or the TypeScript mux. Do NOT promise a universal client error for an old server: only assert what the real server does.
3. Layout: at most 1000 lines per file, at most 7 direct entries per folder (count untracked files), one primary item per file, no inline test module, no new `#[allow]`, no visibility widening.

## Acceptance (observable in CI)

`shamir-e2e` integration tests pass on Linux and Windows with the new matrix tests; rust-guard `modules` (every new file reachable) and layout pass.

## Report (at most ten lines)

Tests added by file, fixtures and how they were produced, behaviours you could not pin and why, line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
