# Brief: offline commands, last findings of the security review (task #2467)

1. HIGH, Windows. An elevated `backup` writes through junctions planted in `<to>`: `reparse.rs` checks only `data_dir`, and `create_dir_all` and the output open in `backup/offline/copy_gate.rs` follow junctions. When elevated, apply `protected_parent` to `<to>` (or its nearest existing directory) for `backup`, `logical-export` and `replication-seed-export`, as `restore` does; and let the copy's OUTPUT side follow no link either, on both systems, as its source side does now.
2. LOW. The snapshot directory may already exist: create the parents, then `<timestamp>` exclusively. A `backup` that stays root checks `<to>` too.
3. LOW. `strict/unix.rs`: refuse a path without a leading `RootDir`; `restore.rs` never passes a raw relative one.
4. LOW. Use `addr_of!` for `d_name` (`strict/unix.rs`) and for the SID (`reparse.rs`).
5. LOW. Mixed ownership is checked at any depth when root would keep root, bounded in time and memory for a large tree: say how.

A test that fails today for each, where it can run without root or elevation; list those that cannot.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
