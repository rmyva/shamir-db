# 342 - TS-CLIENT-DEFECTS-A (task #2149, findings 1-3): IPC reader length limit and linear buffering, interner-ops typed refusals

Strategy: one rush executor, own worktree and branch `fix-tsproto-2149`, based on `fuzz-tsproto-2148` (test-only lane; its red oracles are the acceptance tests). The orchestrator gates, commits, pushes to the fork and reads CI (TypeScript is verified only in the full tier; the orchestrator adds the `[ci full]` marker).

Owner decision 2026-12-08: fix the defects.

Findings to verify and fix (`crates/client/shamir-client-ts/src`):
1. `platform/node.ts` about lines 173-175: when bytes arrive one at a time, the reader re-copies the buffered prefix on every chunk (740 bytes copied for a 38-byte frame; quadratic). Make buffering linear (chunk list plus total length, or a growable buffer with capacity doubling), same output.
2. `platform/node.ts` about lines 193-202: the declared frame length is not checked, although `docs/guide-docs/client-server-protocol-spec/TRANSPORT_UNIX.md` lines 29-32 require 4 KiB before authentication, 16 MiB after, and closing the connection when exceeded; a declared length of 2^32-1 grows `arrayBuffers` by about 16 MiB. Enforce the limit that applies to the connection's current state (read how the client knows it is authenticated), close the socket and reject pending requests with a typed `ShamirDbError`.
3. `core/support/interner-ops.ts` (about lines 387, 426, 452, 614): a hostile map makes it throw a `TypeError` (reading `toString` of undefined) and an unwrapped `Error('invalid InternerKey length: 0')`. Check the shape after decoding and refuse with a typed `ShamirDbError`.
4. The lane's `red_*` tests for these findings become plain tests. Valid frames behave exactly as before. Read every edited file once more for type errors (`tsc` strict) since nothing compiles locally.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
