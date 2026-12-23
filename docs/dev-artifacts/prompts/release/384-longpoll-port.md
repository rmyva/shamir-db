# 384 - LONGPOLL-NOTIFY: port the finished branch `longpoll-notify` onto current master (task #1894)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `longpoll-2210`, based on `origin/master`. The orchestrator gates (fmt, clippy, layout), commits and pushes. Nothing may be built or tested (no cargo test/build/run, no npm).

## What exists

The branch `longpoll-notify` (read-only for you; use `git log`, `git show`, `git diff` to read it) holds a finished, three-round-reviewed implementation of "the replication long poll wakes on the changelog event" (design: `docs/dev-artifacts/design/longpoll-notify.md` on that branch; the original briefs are the commits `590e115ae` and `f6ffb45ed`). The feature commits, in order, are:

- `c21406a78` feat(replication): long poll wakes on changelog visibility, shared wait step, per-repo Notify on RepoChangefeed
- `a24a54c49` fix(replication): longpoll review round (layout of the changefeed tests, tests manifest, wake-vs-fallback tests)
- `ecb2cc50a` test(replication): tests that prove the longpoll wake, race through the publish hook, zero subscribers, shared handle
- `e481370df` test(replication): longpoll round 3 review fixes, follower batch wake test, hang guard instead of a timing bound

The branch is based on a master of 2026-11-26/30; current master has moved a lot (squash-landed batches). A direct `git cherry-pick` of these commits onto master conflicts: `crates/server/shamir-server/Cargo.toml`, `crates/engine/shamir-engine-repo/src/journal/backend/durability_handle/changefeed.rs`, `crates/server/shamir-server/src/engine/db_handler/handlers/repl_handler.rs`, `crates/server/shamir-sync/src/sync/replication/transport/in_process.rs`, `docs/dev-artifacts/design/longpoll-notify.md`, `crates/engine/shamir-engine/src/tx/tests/commit/publication/journal_publish_order_tests.rs`, and four test files that master DELETED or moved (`crates/engine/shamir-db/src/replication_wait/tests/{mod,wait_tests,shared_handle_tests}.rs`, `crates/storage/shamir-tx/src/changefeed/tests/longpoll_notify_tests.rs`).

## What to do

1. Understand the feature from the diff `c21406a78^..e481370df` (production files: `replication_wait.rs`, the `RepoChangefeed` per-repo Notify in `shamir-tx/src/changefeed/feed/core.rs`, the publish hooks in the journal/commit/receipt paths, `repl_handler.rs` and the in-process transport using one shared wait step) and from the design doc.
2. Port it by MEANING onto current master files (do not use `git apply` blindly): for each hunk find where the code lives NOW (`git log origin/master --follow`, `grep`), including files master moved or deleted (use `git log origin/master --diff-filter=D --name-only -- <path>` to see what replaced them). Keep master's structure, naming and the rules from `CLAUDE.md` (one file = one primary export, tests in `tests/` folders with a manifest `mod.rs`, no logic in `mod.rs`, no inline `#[cfg(test)]` modules, imports at the top, comments terse).
3. Carry the tests over to the places master uses for such tests (a replacement for each deleted test file; the wake-proof tests, the zero-subscriber and shared-handle tests, the publish-order race through the hook, the follower batch wake test with a hang guard instead of a timing bound). Never weaken an assertion; a test that cannot be ported must be reported with the reason.
4. Dependencies: the original commits touched `Cargo.toml` of shamir-tx, shamir-sync and shamir-server (a one-line change each). Look at what exactly changed. If it is a dependency or version change, do NOT make it: report it and design the code so that it works with the manifests as they are on master (the standing owner rule: versions and dependencies only on the owner's word). If it is only a feature or dev-dependency already present in the workspace, say so in the report.
5. The user-facing doc line (`docs/guide-docs/guide/08-interconnect.md`) and the design doc `longpoll-notify.md`: port to the current text.

## Constraints

No dependency or version change, no visibility widening (`pub(crate)` stays `pub(crate)` unless the original already needed it and the owner-facing report names it), no `#[allow]`, no production behavior change beyond the feature. At most 1000 lines per source file, at most 7 direct entries per folder (count untracked files). Re-read every changed file at the end for the class of error CI cannot show you early: module paths after moves, imports, privacy, `cfg(test)` gating, unused items, missing `mod` lines.

## Report (at most twelve lines)

Which production files changed and how each hunk was mapped; where each test went; any Cargo.toml change found and how you handled it; anything not portable; the crates for the orchestrator to gate.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
