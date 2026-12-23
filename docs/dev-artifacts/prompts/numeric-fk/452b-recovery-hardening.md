# Brief: recovery hardening (task #2307, security finding H2)

`recover-superuser` must be started as root / elevated Administrator (owner's rule, stays), but today it then works AS root inside a data directory that the unprivileged service account controls. That account can become root:

- it replaces `.shamir.lock` with a symlink to a system file: the lock is opened through the link, truncated and written (`crates/server/shamir-sync/src/sync/durability/maintenance_lock.rs`);
- it swaps a directory for a symlink while `give_back` walks the tree, and `lchown` hands it a system file (`superuser_recovery/ownership.rs`);
- the stores open and write `users/` and `server_meta/` through any planted link.

## Goal

1. Unix: after the privilege check and before anything in the data directory is opened or created, the work runs with the uid, gid and groups of the data owner, irrevocably and for EVERY thread that touches the directory (the Tokio runtime already runs; a per-thread call is not enough). A symlink at the data directory's `users/` is refused when the owner is read. `ownership.rs` and the hand-back disappear. If the data really belongs to root, there is nothing to drop.
2. No way around the owner's rule: an unprivileged caller must not reach the work through a hidden argument, variable or re-executed child without it being refused.
3. Windows: reparse points at `users/`, `server_meta/` and `.shamir.lock` are refused before use.
4. The maintenance lock never follows a symlink and never truncates a file that is not the lock, for its other users as well.
5. Tests for every refusal that can run without root; say which cannot.

No new crate in `Cargo.lock` and no version change; a crate that is already in the lockfile at that version may become a direct dependency if nothing else works, and the report says so. Correct the operator documentation.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
