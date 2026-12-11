# 435 - Windows flake: `captured_orphan_wal_is_replayed_strictly_on_tampered_point` fails in `hash_file` (code 33) (#2232)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `flake-win-hash-2210`, based on upstream master. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## Evidence (CI ground truth, fork run on an unrelated branch, `cargo test lib (windows-latest)`)

```
FAIL [14.023s] shamir-server engine::db_handler::tests::policy::backup_online::restore::restore_tests::captured_orphan_wal_is_replayed_strictly_on_tampered_point
panicked at crates\server\shamir-server\src\engine\db_handler\tests\policy\backup_online\restore\fixture.rs:619:53:
hash file: Os { code: 33, kind: Uncategorized, message: "The process cannot access the file because another process has locked a portion of the file." }
test thread panicked at ...\restore_tests.rs:443:6
```

The test passed in other runs of the same code, so it is a flake (a failure without a code change). Windows error 33 is `ERROR_LOCK_VIOLATION`: a byte-range lock (`LockFileEx`/`fs2`/`fd-lock` style) held by a live handle makes a read of the locked region fail with this error.

## Work

1. Read `restore/fixture.rs` (`collect_files`, `walk_files`, `hash_file`, around lines 596-640) and the test at `restore_tests.rs` around line 443, then find what holds a byte-range lock on a file under the directory being hashed at that moment (a still-open store, WAL segment or lock file of the source or of the restored target; read the storage crates' lock usage with Grep: `lock_exclusive`, `try_lock`, `LockFileEx`, `fs2`, `fd_lock`, `File::lock`). Name the exact file kind and the exact owner in your report; decide from the code, not from guessing.
2. Fix the CAUSE, at the narrowest layer that owns the invariant: if the fixture hashes a directory whose store is still open, make the test close/drop the owner (or hash a directory that is quiescent) before walking it; if the lock file is meant to be excluded from content hashing, exclude it by an explicit documented rule that does not hide real files. A bare retry loop, a sleep, or a swallowed error is NOT a fix. Never weaken an assertion.
3. Register the flake and add failure-only diagnostics per the repository rule (see "Every flaky test carries failure-only diagnostics" in `CLAUDE.md`): add an entry to `docs/dev-artifacts/design/flake-failure-logs.md` (read its format first) and instrument the test with `shamir-test-diag`'s `FlakeGuard` (timeline marks and state notes only; `shamir-test-diag` must already be a dev-dependency of `shamir-server`, otherwise say so in the report and do NOT add a dependency or change a manifest).
4. Check the sibling tests of the same fixture (`restore_tests.rs`, `schema_migration_restore_tests.rs`, others using `collect_files`/`hash_file`) for the same race and fix the class once.

## Do not touch

Production code unless the cause is genuinely in production (then say so first in the report and make the smallest fix with a test), manifests, versions, other tests.

## Hard constraints

- No dependency or version change (no crate, npm package, action, tool or image pin), no tag or release. Where the work seems to need one, say so in the report and stop that part.
- No machine paths in any file you write.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates for the crates you name), no npm, no test run, no git mutation (the orchestrator commits). Re-read every changed file at the end for imports, privacy, unused items, module paths and `cfg(test)` gating, because CI cannot show them early.

## Report (at most fifteen lines)

The root cause (file kind, owner, why intermittent); what changed (files, line counts); the flake registry entry; what breaks if the fix is reverted; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-server.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
