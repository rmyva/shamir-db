# Brief: ENGINE-CUT-TX (task #2417) - the tx layer becomes the crate `shamir-engine-tx`, redone on the current `master`

The third extraction of `docs/dev-artifacts/design/engine-layering.md`. `shamir-engine-repo` and `shamir-engine-table` have landed; the `tx` layer has not. The branch `fork/engine-cut-tx` (head `431ca6866`, based on `ffceb826a`) once did the whole cut and compiled; since then `master` changed about 60 files under `crates/engine/shamir-engine/src/tx` (4000 lines added, 1400 removed) and 280 files of the crate. That branch is a REFERENCE: never merge it and never copy a whole file from it, because its bodies are outdated. Do the move on today's code and read the old branch to see how each obstacle was solved.

Read, in this order: the design (sections 1, 2, 5, 6, 7.4, 8, 9); the old briefs, `git show fork/engine-cut-tx:docs/dev-artifacts/prompts/release/166-engine-cut-tx-r4c.md` with `-round2.md` and `-round3.md` (goals and lessons; the policy below replaces theirs); the old result, `git diff ffceb826a fork/engine-cut-tx -- '*.toml' .github scripts crates/engine/shamir-engine-tx/src/lib.rs crates/engine/shamir-engine/src/lib.rs`; and its last fixes, `git log ffceb826a..fork/engine-cut-tx`.

## Goal

1. A new crate `crates/engine/shamir-engine-tx` holds the `tx` layer (module `tx/`, `TxHorizon`, `RepoCore`, their tests). Files are moved with file-system moves, names are kept, no logic change, no formatting sweep. The engine group then has exactly 7 crates.
2. `shamir-engine` keeps every public path of design section 9.1 through re-exports. Dependents compile without edits; a forced one-line path fix is made and reported.
3. Tests that need `RepoInstance` stay compiled in the facade crate, as the old branch did. Known traps from it: test seams used by facade tests must be active under the `test-util` feature and not only under `cfg(test)`; subprocess test filters name tests by their full path; files included by `#[path]` reach internals through the facade. Count `#[test]` and `#[tokio::test]` functions before and after: the totals must be equal.
4. Feature forwarding, `build.rs` cfg emission, benches, doctest flags, `.github/workflows/ci.yml` (rustdoc cells, feature cells), `scripts/ci/gates/features_matrix_check.py` with its test, `scripts/test.sh` scopes, `.rust-guard/owned_impl.toml`, `.rust-guard/atomic_orderings.toml`, the raw-handle scan and the workspace table of `CLAUDE.md` follow the way the two landed crates are wired.
5. Visibility grows only where a cross-crate path needs it, as narrowly as possible, never with `#[allow]`. List every widened item (path, old, new, reason).

## Not yours

`.rust-guard/stages.toml`, `.rust-guard/stages/` and `.rust-guard/layers*.toml`: the orchestrator generates the campaign delta from CI logs. `Cargo.lock` is updated by cargo itself. Another lane is editing `crates/query/shamir-query-types`, `crates/query/shamir-wire-derive` and `crates/engine/shamir-engine/src/query/batch/runner/result_size.rs`: do not touch them.

## Gates after your last edit

`cargo fmt` for the touched crates; then, one crate per invocation, `cargo clippy -p <crate> --all-targets -- -D warnings` for `shamir-engine-tx`, `shamir-engine-repo`, `shamir-engine-table`, `shamir-engine-query`, `shamir-engine-validator`, `shamir-engine`, `shamir-db`; the lib-only cells `cargo clippy -p shamir-engine-tx --lib -- -D warnings` with default features, with `--no-default-features` and with `--features test-util`; `cargo check --all-targets` for `shamir-sync`, `shamir-server`, `shamir-e2e`; the layout gate (it reads tracked files only, so count new folders by hand).

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 1` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

## Report

One standalone message in English: what moved and what stayed (files, tests, equal totals); how each public path of 9.1 resolves; the widening table; the CI and script edits file by file; every gate with its exit code and whether it ran after the last edit; what is open. If you run out of room, stop at a state that compiles and say exactly where you stopped. Never write "done" while an item is open.
