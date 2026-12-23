# Brief 2477 (counts and cache memory): `count(*)` after a restart, one bound for the read caches

Task #2477. Agent type: `sh`. Worktree: `repo-buffer`, at the head of `next-landing`. Continues `2477-repo-buffer.md`.

1. **`count(*)` after a restart.** An unfiltered count returns the stored counter (`read/execution/dispatch.rs`), and the counter seems to be saved only on a rename, a repair and a replica load. Prove it: rows written, a clean shutdown, a start, a count; the same after a killed process, after a rollback, after a follower apply, after a backup and restore, after a logical import. If it is wrong anywhere, the count must be exact after every one of these, without a full scan per query and without a write to the counter that costs every commit an extra fsync: derive it at recovery, save it with the checkpoint that truncates the WAL together with the version it counts to, or mark it unknown and count once. The unique and keyset proofs that rely on `count() == 0` are worse than a wrong number: check them first. Say what happens to a data directory whose counter is already wrong, and what `doctor` reports.
2. **One bound for all read caches of a server.** Each cached store may hold 64 MiB or 100 000 entries, two stores per table, and nothing bounds the total. Add one server-wide limit with a default derived from the machine or a fixed one (say why), a configuration key, and a metric for the memory held. The per-table configuration stays an upper bound under it. Idle caches give way to busy ones. No lock on the read path (`CLAUDE.md`, code ideology). Embedders get the same through `shamir-db`.
3. **Cost of a write.** `ReadCacheStore` runs each write on a spawned task so that a dropped caller does not end the key's epoch early. Look for a way without a task per write on the commit path (the guard can outlive the caller by other means). If a task is the right answer, say why; do not measure on this machine.
4. Two refusal texts still tell the user to use a raw fjall repository although a normal one works; correct them with the test that pins the wording.

Documentation: `03-storage.md`, `07-operations.md` (configuration, metric), `KNOWN_LIMITATIONS.md`, `CHANGELOG.md`.

Sibling lanes: `drop-removes-data` (interrupted changes, writing batches, `CREATE TABLE`), `migration-history` (schema rule literals), `replication-identity` (subscriptions), `client-parity`. Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

