# 365 - shared request/reply strictness on the wire integration branch (task #2031 groundwork, decision Q3)

Strategy: one rush executor, own worktree and branch `wire-strict-2210`, based on `wire-integ-2210` (numeric body codec, dual named/numeric ingress, plus master's strict decoding #2203 merged by hand). The orchestrator gates, commits and pushes. Nothing may be built, tested or run.

## Why

After the merge two strictness layers coexist: master's depth-free extent scanner and trailing-byte refusal on the named path, and the integration's raw physical depth bound (`MAX_RAW_WIRE_DEPTH` = 256, `wire/preflight/raw_cursor.rs`) that today guards NUMERIC requests only. Decision Q3 (design `docs/dev-artifacts/design/wire-dict-2-step-6-roots.md`, lines about decode depth): ONE shared, iterative ingress bound that runs BEFORE any recursive decode on both forms, no stacked scans, no per-root constants; full consumption (no trailing bytes) on both forms of both requests and replies; semantic caps (alias occurrence cap, collection caps) stay independent. A constant alone proves nothing about stack safety: do not claim it does.

## What to deliver

1. In `crates/query/shamir-query-types/src/wire/{preflight,codec/entry.rs}` (and tests): make the named request path pass through the same bounded iterative raw-depth walk before the recursive decoder, reusing the existing raw cursor; the numeric path keeps its caps. Exactly one walk per message. The named path keeps its diagnostics and exact success bytes.
2. Rust client `crates/client/shamir-client/src/client/api/codec.rs` and the strict helpers in `crates/client/shamir-client/src/error.rs`: replies on both forms refuse trailing bytes and over-deep bodies with typed errors before recursive decode; KEEP master's string-`kind` refusal on the named reply arm (`decode_db_response_strict`), never restore a plain `from_slice`.
3. Tests (separate `tests/` files, no inline test modules): exact consumption on both forms; the exact depth boundary (limit passes, limit+1 refuses) for requests and replies; legitimate builder-produced bodies at realistic depth pass; the alias cap and error-layer behaviour unchanged; one control per refusal that the refusal is typed, not a panic.
4. NOT in scope: server entrance files (`executor.rs`, `token_loop.rs`, `native_handler.rs`, `core.rs`), DTOs, `numeric_vectors.json` and `vector_tests.rs`, TS code, any dependency or version, any new `#[allow]` or visibility widening.
5. Layout: at most 1000 lines per file, at most 7 direct entries per folder (count untracked files), one primary item per file, `mod.rs` re-exports only.

## Acceptance (observable in CI)

`cargo clippy --all-targets -D warnings` and `cargo fmt --check` clean for `shamir-query-types` and `shamir-client`; lib tests of both crates pass on Linux and Windows; layout and rust-guard pass; no master or integration test lost or weakened.

## Report (at most ten lines)

The one walk and where it sits in each path, the constants kept, every place that still decodes without the walk (with reason), line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
