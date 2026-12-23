# 185 — IMPORT-PUBLISH-DIRSYNC (task #2056)

Strategy: one rush executor session on branch `import-dirsync`, forked from `logical-import-speed` (task #2052, CI green including the 1 GiB test). Scope siblings running in parallel in OTHER worktrees: the wire dictionary codec (`shamir-query-types`), SCRAM-PIN step 3b (`shamir-client`, `shamir-connect`, shell connect) and PORTABLE-DB-NAMES (database name rules in `shamir-db`, `shamir-server` driver, `shamir-sync`): do not touch them.

## Goal and why

A logical import builds the new database in a staging directory and publishes it by one rename (`logical_import/stage/dir.rs`, `StageDir::publish`). The rename is the commit point, but nothing makes the PARENT directory entry durable: after a power loss that follows the success report, the published name can be missing while the importer already told the operator it was done. Design `docs/dev-artifacts/design/logical-dump.md` section 4 requires the publication to survive. The logical EXPORT already solved the same problem for its final file (`logical_dump/staging.rs`: the parent directory is synced after the link, a failure is reported truthfully and the published file is retained).

## Acceptance (observed in CI, never run locally)

1. After a successful publishing rename the parent directory is synced where the platform allows it (Unix); where it does not (Windows directory handles), the behaviour is the one the export already documents, stated in a one-line comment. The sync happens on the success path BEFORE the import reports success and after the receipt is already durable.
2. A failure of the parent sync after the rename is reported as a typed import error that says the target WAS published and retained (no rollback, no deletion of the published directory, no second rename), mirroring the export's message discipline. The exit path of the caller (`import`) keeps its existing cleanup of leftovers and the lock.
3. Tests on the REAL publish function with an injected sync outcome (a seam, not a mock of the whole stage): the order rename -> parent sync -> success; a failing sync leaves the published directory in place and returns the typed error; the existing refusal paths (target appeared meanwhile, cancellation, retries of transient Windows sharing errors) behave exactly as before; the imported database still opens and verifies.
4. No change to import speed work, receipts, preflight, name rules or the dump side.

## Out of scope, do NOT touch

`logical_import/load/**`, `preflight.rs`, `driver.rs` name checks, anything under `logical_dump/` except reading it as the model, `shamir-db`, `shamir-sync`, specs and guides.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-server` (write) and ONE `cargo clippy -p shamir-server --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (ten lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result.
