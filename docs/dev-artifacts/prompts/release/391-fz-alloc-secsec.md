# 391 - fuzz tail: one global allocator per lib-test binary and a folder over the entry limit, crate `shamir-server-security` (task #2214)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-alloc-secsec-2210`, based on `fuzz-tail-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## Failure 1 (gate, clippy on `shamir-server-security` lib test)

`error: cannot define multiple global allocators`. A test binary may hold exactly ONE `#[global_allocator]`. Master already defines the crate's single lib-test allocator in `crates/server/shamir-server-security/src/security/tokens/tests/hostile_input/alloc_probe.rs` (`CountingAllocator`, thread-local `WATCHING`/`ALLOCS`/`BYTES`, `pub fn arm()` and `pub fn disarm() -> (allocs, bytes)`). The ported fuzz branches added two MORE, each written when it was the only one:

- `crates/server/shamir-server-security/src/security/perimeter/http_login/wire/tests/hostile/support.rs` (line ~50)
- `crates/server/shamir-server-security/src/security/perimeter/http_ws/tests/hostile_input/upgrade_head.rs` (line ~477)

(`crates/server/shamir-server-security/tests/tls_load_hostile_tests.rs` is an integration-test binary of its own and keeps its allocator.)

## Failure 2 (layout gate)

`VIOLATION dir crates/server/shamir-server-security/src/security/perimeter/http_rest/tests: 8 direct entries (limit 7)`. The port added `hostile_input/` next to `bucket_tests.rs`, `entry_fuzz/`, `gate_tests.rs`, `maintenance_tests.rs`, `mod.rs`, `redaction_tests.rs`, `scope_tests.rs`. Bring the folder to at most 7 entries by moving a coherent group into a topical subfolder (for example the two hostile suites `entry_fuzz/` and `hostile_input/` into one folder, or the plain behavior tests `bucket_tests.rs`, `scope_tests.rs` into one folder), fixing `mod.rs` and every `super::`/`crate::` path of the moved files. A move must not change any test body.

## What to do

1. Read the three allocators and every use of the two new ones (their tests and helper modules).
2. Remove the two extra `#[global_allocator]` items and their counting types; make those tests measure through the existing allocator in `alloc_probe.rs`. If the semantics differ (requested versus live bytes, allocation counts versus bytes, the largest single request, thread-local arming for tests that spawn work on other threads), extend the existing allocator additively (existing callers and their assertions must behave exactly as before) and use it. Keep the oracle of every test (same bound, same input); never weaken an assertion; a bound whose measure changed must be re-derived with the derivation in a short comment. Say in the report if a test measures work on threads other than the armed one.
3. Do the folder fix of failure 2.
4. Update doc comments that claim "no other global allocator" so they stay true.

## Constraints

No dependency or version change, no visibility widening beyond `pub(crate)` inside the crate, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, `mod.rs` manifests only, imports at the top, terse comments, at most 1000 lines per file, at most 7 direct entries per folder (count untracked files). Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items, module paths after moves).

## Report (at most ten lines)

What changed in the allocator and in each test, how each measure maps, which folders moved, files touched, crate to gate (`shamir-server-security`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
