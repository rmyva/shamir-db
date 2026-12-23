# Brief: a replica's first load keeps the journal and resumes (task #2199)

Base: the combined landing, whose full CI matrix is still running; this lane lands after it as part of the next landing. Sibling lanes work or have finished (create-table-schema, retention-persist, offline-commands, scoped-reads, engine-windows, buffer-config, seed-retention): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

## Goal

Branch `mz-seed-2199` (`c27002056`) holds failing oracles, the report `docs/dev-artifacts/reports/2026-12-08-seed-retention-resume.md` and brief 332, written before the transaction layer moved to the crate `shamir-engine-tx`. Read them with `git show mz-seed-2199:<path>`.

1. Carry the oracles over to this branch.
2. While a replica loads its first copy, the source keeps the journal it will need next: a pin taken before the copy starts, renewed while the load lives, released at the end or on cancel, and bounded by an age limit so that a dead replica cannot fill the source's disk. Say what the operator sees and can set.
3. A load that broke off continues where it stopped after a restart of either side; what was already loaded is verified, not trusted. A source that was re-seeded meanwhile forces a clean start.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
