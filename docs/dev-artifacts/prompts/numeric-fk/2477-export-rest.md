# Brief 2477 (export rest): logical export and the account switch

Task #2477, points 3, 7 and 8. Agent type: `sh`. Worktree: `export-rest`, at the head of `next-landing`.

1. **The logical export loses buffer settings.** It carries only `ttl_ms`; `max_bytes` and `max_entries` of a table's buffer configuration are lost at import. Carry the whole configuration (`shamir-sync` `replication_seed/artifact/logical_dump`, `shamir-server` `logical_dump/driver.rs`, `logical_import/load`). This changes the format: follow the versioning rules the format already has (what an older reader and an older artifact do), refuse what cannot be represented, and document it.
2. **Without a configured root for the logical export, a write runs inside the connection task**, and the shutdown deadline can cut it short. Find the path, state precisely what is cut (which file or catalogue row can be left half written), then move it to a task the shutdown waits for, as the other operator runs do. If there is no such write any more, say so.
3. **The switch of the account by the offline commands is proved only by unit tests.** The offline commands that write the data directory, started as root on Linux, continue as the owner of the directory (`src/boot/policy/offline_access`). Add a CI step that really does it: create an unprivileged user, a data directory owned by it, run the offline commands under `sudo`, and check that no file of the directory belongs to root, that a server run by that user starts afterwards, and that a refusal (foreign owner, group-writable parent) is one. Use a job that already builds the server binary on Linux; build nothing twice. A run in which the step did not execute is red. Keep `edges.toml`, the merge gate and their Python tests consistent.

Sibling lanes: `migration-history` (online backup, schema migrations), `drop-removes-data` (renames, held repositories), `replication-identity` (seed transfer, change feed, `replication_seed` transport and fence), `client-parity`, `ts-live-browser` (`.github/actions` of the live TypeScript lane). Do not touch their subject; in `replication_seed` change only the logical dump.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

