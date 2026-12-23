# 371 - replace once_cell::sync::Lazy with std::sync::LazyLock (task #2209)

Strategy: one rush executor, own worktree and branch `lazylock-2210`, based on `origin/master`. The orchestrator gates, commits and pushes. Nothing may be built, tested or run.

## What to deliver

1. Replace every `once_cell` use in `crates/server/shamir-server` and `crates/server/shamir-server-security` with the standard library (`std::sync::LazyLock`, `std::sync::OnceLock` where a `OnceCell` is used). Known sites on master: `shamir-server-security/src/security/observability/logging/mod.rs`, `shamir-server/src/engine/subscriptions/cache/decode_cache.rs`, `shamir-server/src/engine/subscriptions/cache/deliver_cache.rs`; search both crates (and their tests and benches) for any other `once_cell` use.
2. Remove the `once_cell` line from the `[dependencies]` (and `[dev-dependencies]` if present) of exactly these two manifests. Do not touch any other manifest, version or `Cargo.lock` by hand; the orchestrator's gate refreshes the lockfile.
3. Behaviour must not change: the same initializer runs at most once, on first access; keep each static's type and visibility exactly (no visibility widening), imports at the top of the file, no new `#[allow]`.

## Acceptance (observable in CI)

`cargo clippy --all-targets -D warnings` and `cargo fmt --check` clean for `shamir-server` and `shamir-server-security`; their tests pass on Linux and Windows; no `once_cell` left in either crate.

## Report (at most six lines)

Sites changed, manifests changed, anything that could not use `LazyLock` and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
