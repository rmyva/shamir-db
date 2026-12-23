# 22 — CI-EDGE-WIRE-DICTIONARY: a change of the wire dictionary alone must select the tests that read it (task #2122)

Strategy: ONE rush executor session `ci-edge-wire-dict-1` on branch `ci-edge-wire-dict` (worktree `ci-edge-wire-dict`), base = branch `wire-dict-2-integ` at `2ba29d636`. Sibling lanes in OTHER worktrees, do not touch: the import lanes (`shamir-server`), a docs lane (`docs/guide-docs/**` prose), a read-only reconciliation lane. Python and TOML only; no Rust, no TypeScript source changes.

## Goal and why

A review of 2026-12-04 showed a blind spot of the CI selector. The TypeScript test `crates/client/shamir-client-ts/src/core/support/wire-dict/ids/__tests__/ids-drift.test.ts` (around line 62) reads `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` and compares the generated TypeScript id tables with it; the Rust vector tests of `shamir-query-types` read the same dictionary. The selector (`scripts/ci/matrix/selection.py`, around lines 364 and 507) treats everything under `docs/` as documentation without tests, and `scripts/ci/matrix/edges.toml` has no declared edge for this file. So a pull request that changes ONLY the dictionary selects neither the `ts unit` job nor the Rust tests that would catch the drift; green tests on the current SHA do not refute this.

## Acceptance (observed in CI, never run locally)

1. A declared edge in `scripts/ci/matrix/edges.toml` (the mechanism already used for other non-Cargo edges: read how existing entries are written and follow that form) from exactly this one JSON file to the consumers that read it: the TypeScript unit job of the client and the tests of the Rust crate that reads it (find them by reading, do not guess; name them in the report). Other files under `docs/` stay documentation without tests.
2. A selector test (in the existing selector test files, following their style) for exactly this change: a diff that touches only the dictionary file selects the TypeScript unit job and the Rust crate tests the edge declares; a diff that touches only another doc file under `docs/guide-docs/client-server-protocol-spec/` selects nothing new. If the existing edge mechanism cannot express a file-to-job edge for the TypeScript job, extend the mechanism minimally and test the extension; say so in the report.
3. If a document or comment lists the declared edges, add the new one there (surgical).

## Out of scope, do NOT touch

Workflow files, other selector rules, any Rust or TypeScript source, the dictionary content itself.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
