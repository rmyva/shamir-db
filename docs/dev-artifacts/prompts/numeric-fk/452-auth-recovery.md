# Brief: AUTH-RECOVERY (task #2452) - an offline command gives one superuser a new way in

## Why

When the only superuser loses both the password and the login key, the only way back today is backup, restore and `release-quarantine` (`docs/guide-docs/client-server-protocol-spec/IMPLEMENTATION_GUIDE.md` section 5.6). That quarantines every account, revokes every key and ends every session. The `--regen-bootstrap` command of older documents does not exist.

## Goal (owner's decision)

An offline server command that, for ONE existing superuser named by the operator:

1. runs ONLY when the OS process is root (Unix, effective uid 0) or an elevated Administrator (Windows), and refuses otherwise with a clear message before touching anything;
2. runs only while no server holds the data directory (the existing instance lock);
3. issues a new one-time bootstrap token for that account, shown once, never logged;
4. revokes that account's login keys and session families and lets it set its first own password again;
5. leaves every other account untouched and writes an audit record.

It refuses a user who does not exist or is not a superuser. It reuses the machinery of the bootstrap token and of `release-quarantine`. Use OS calls from crates the workspace already depends on; add no dependency.

Tests: the privilege check is a seam, so that tests cover both answers without running as root; the refusal leaves the data directory byte-identical; after recovery the new token logs in, the old password and keys do not, another account still logs in; a server that is running makes the command refuse. Update the operator documentation and the protocol pages that describe recovery.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
