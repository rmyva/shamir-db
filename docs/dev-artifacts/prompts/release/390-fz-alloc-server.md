# 390 - fuzz tail: one global allocator per lib-test binary, crate `shamir-server` (task #2214)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-alloc-server-2210`, based on `fuzz-tail-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## The failure (gate, clippy on `shamir-server` lib test)

`error: cannot define multiple global allocators`. A test binary may hold exactly ONE `#[global_allocator]`. Master already defines the crate's single lib-test counting allocator in `crates/server/shamir-server/src/tests/boot/config/hostile_input/alloc.rs` (thread-local `ARMED`/`REQUESTED`, `pub(crate) fn armed_bytes<T>(body) -> (T, u64)`; `src/main.rs` has the production allocator, but that is the bin target, not the lib test). The ported fuzz branches added two MORE, each written when it was the only one:

- `crates/server/shamir-server/src/boot/config/diagnostics/backup_online/adapter/tests/hostile_input/alloc_counter.rs` (line ~36)
- `crates/server/shamir-server/src/engine/server/server_launcher/http/tests/hostile_peer_tests.rs` (line ~96)

## What to do

1. Read the three allocators and every use of the two new ones (their tests and helper modules).
2. Remove the two extra `#[global_allocator]` items and their counting types; make those tests measure through the existing allocator in `src/tests/boot/config/hostile_input/alloc.rs`. If the semantics differ (requested bytes versus live bytes, allocation counts, largest single request, a global counter versus a thread-local armed one for tests that spawn work on other threads), extend the existing allocator additively (existing callers and their assertions must behave exactly as before) and use it. Keep the oracle of every test (same bound, same input); never weaken an assertion; a bound whose measure changed must be re-derived with the derivation in a short comment. If a test measures work that runs on threads other than the armed one, say so in the report and keep it correct.
3. The module that holds the single allocator must be reachable from all three places (visibility inside the crate only: `pub(crate)`); relocate the shared allocator module to a neutral place under `crates/server/shamir-server/src/tests/` ONLY if reachability requires it, with `mod` lines updated.
4. Update doc comments that claim "no other global allocator".

## Constraints

No dependency or version change, no visibility widening beyond `pub(crate)` inside the crate, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, `mod.rs` manifests only, imports at the top, terse comments, at most 1000 lines per file, at most 7 direct entries per folder (count untracked files). Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most ten lines)

What changed in the allocator and in each test, how each measure maps, files touched, crate to gate (`shamir-server`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
