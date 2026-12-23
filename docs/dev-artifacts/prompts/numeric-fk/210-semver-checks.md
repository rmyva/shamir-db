# Brief: SEMVER-CHECKS-CI (task #2210) - CI shows breaking changes of the public Rust API

All Rust crates have `publish = false`; clients ship as release attachments, nothing goes to a registry. `cargo-semver-checks` therefore needs a git baseline, not a registry one. The owner decided on 22.12 to do this now.

## Goal

1. Find which crates are the public Rust API for a user of the product (the client SDK and the crates whose types it re-exports; the guest SDK for WASM functions) and justify the list.
2. A CI job runs `cargo-semver-checks` for the affected ones of these crates against a git baseline: the newest release tag that is an ancestor, otherwise the merge base of the pull request. Pin the tool version and the action the way this repository pins others, respect the dependency cooldown rule, use its caches.
3. While the version is `0.1.0-alpha.*` a breaking change is allowed, so the job reports (job summary with the list of breaking changes) and does not fail; an error of the tool itself does fail. From the first version without a pre-release suffix the job is strict, without another edit of the workflow. Put this decision into a small tested Python helper under `scripts/ci/`.
4. The merge gate, its inventory tests, the job matrix and `CLAUDE.md`/`AGENTS.md` follow the rules of the neighbouring jobs. Drafts do not run it.
5. Say how long the job is expected to take only if you can take it from existing evidence.

You may run the Python tests of `scripts/ci` that you touch. Do not install tools on this machine and do not change versions or dependencies of the workspace.

## Not yours

All Rust sources; the live client jobs of the branch `live-gate-2434`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
