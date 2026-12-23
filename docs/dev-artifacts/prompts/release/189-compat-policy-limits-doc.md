# 189 — COMPAT-POLICY-AND-LIMITS-DOC: compatibility policy, "Limits of the first release", limits reference (task #2135, documents only)

Strategy: ONE rush executor session `compat-limits-doc-1` on branch `compat-limits-doc` (worktree `compat-limits-doc`), base = `origin/master` at `ffceb826a`. DOCUMENTS ONLY: no Rust, TypeScript, workflow, `Cargo.toml` or `CHANGELOG.md` change. Sibling lanes in other worktrees, do not touch their scopes: the import lanes (`logical-dump.md`, the 1 GiB test), a CI-selector lane (`scripts/ci/**`), a read-only reconciliation lane (a report under `docs/dev-artifacts/reports/`). `docs/guide-docs/KNOWN_LIMITATIONS.md` section 11 (scale) is reserved for a later measurement task: leave that section alone.

## Goal and why

A review on 2026-12-04 compared the release-1 plan (`docs/dev-artifacts/release-1/`) with the repository and found that the first public release is missing four documents. All four are user-facing and every fact in them must be verified in the code, never guessed:

1. **Compatibility policy.** What the project promises across versions from 0.1.0 on, and what it does not: the wire protocol and its version negotiation, the on-disk formats (WAL, manifests, storage, backup and logical dump formats, with the format-version fields that already exist), the client libraries' public API, the query/OQL surface, the configuration keys; how a breaking change is announced (changelog, deprecation window, migration notes); what an upgrade and a downgrade do to existing data; how the release channels relate (`0.1.0-alpha.N`, `0.1.0-rc.N`, `0.1.0`). The on-disk format currently depends on the unmaintained `bincode` crate (RUSTSEC-2025-0141): state the facts and the options, do not decide.
2. **A section "Limits of the first release"** (required by `docs/dev-artifacts/release-1/06-deferred-and-non-goals.md` section 4; read it first and satisfy exactly what it asks): what is deliberately not in 0.1.0, what is measured and what is extrapolated, the supported platforms of the release archives (read `.github/workflows/release.yml`), and the known operational limits. Link, do not duplicate, the existing `KNOWN_LIMITATIONS.md`.
3. **A limits reference.** One table: every hard limit a user can hit (frame and message sizes, key and value sizes, names of databases, repositories, tables, fields and their reserved names, batch and query size caps, depth caps, connection, session and cursor caps, rate limits, backup and import limits and so on). Each row: the limit, its value, the unit, where it is enforced (constant name and file), what the user sees when it is exceeded (the error). Find them by reading the code; each row must cite a constant that exists. Group by area.
4. **Two short facts for operators:** the order in which rows are sorted when no order is requested (and what is stable), and the minimum glibc / OS baseline of the Linux release binary (derive it from the build image in `release.yml`; if it cannot be derived by reading, say "not verified").

Language: follow the language of the neighbouring files of the folder each document lands in, state the choice in the report, and do not translate or rewrite existing files. A decision that belongs to the owner and is not made yet (version bump, release candidate stage, platforms, client distribution, the `bincode` freeze, documentation language, scale limits) is written as a visibly marked "PROPOSED, owner decision pending" line with the default, never as a settled fact.

## Acceptance

1. The four documents exist where a reader looks for them (extend the guide's existing structure under `docs/guide-docs/`, update its index or contents file; do not create a parallel documentation tree; name every new file in the report).
2. Every number and every claim is traceable: the limits table cites constants, the platform list cites `release.yml`, the format-version statements cite the code that writes them. A claim you could not trace is removed or marked "not verified".
3. No raw JSON queries in examples (the builder-only rule of the repository); no machine paths; no version bump; no change to files outside `docs/`.
4. `python -I scripts/ci/check_layout.py` passes (docs are exempt from the limits, but run it anyway and report the rc).

## Out of scope, do NOT touch

`CHANGELOG.md`, `SECURITY.md`, `README.md` release sections (a separate task owns the release mechanics), `KNOWN_LIMITATIONS.md` section 11, any file outside `docs/`.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
