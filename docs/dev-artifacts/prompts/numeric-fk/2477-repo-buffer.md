# Brief 2477 (point 4): a repository made by CREATE REPO has no buffer

Task #2477, point 4. Agent type: `sh`. Worktree: `repo-buffer`, at the head of `next-landing`.

`default.main` and imported repositories use `BoxRepoFactory::fjall` (with `MemBuffer`); `CREATE REPO` uses `fjall_raw` (`execute/admin_db/admin_db_repo.rs`), so its tables have no read cache and refuse every buffer configuration. Same engine, two behaviours, chosen by how the repository was made.

1. **First establish whether the buffer can lose anything confirmed.** Records are written through; `__info__` (index postings, metadata) and the interner are written back with a delay. For a buffered repository follow: a reply with `buffered` and with `synced` durability, a process kill, a power loss, the WAL and its truncation (does a truncation wait for the delayed writes?), an online backup, a dropped or renamed table with writes pending, shutdown. Write down per case what recovers it, with file and line. If a case loses a confirmed write or leaves an index that disagrees with its records, that is a defect of `default.main` today: prove it with a test and fix it before anything else.
2. **If the buffer is safe,** make `CREATE REPO` with `fjall` (and without an engine) buffered, like `default.main`. The catalogue label tells the two apart (`fjall`, `fjall_raw`): a repository made earlier opens as it was made. Decide with a reason whether it may be converted at a start, and what `hybrid` does (its records are in memory; only its mirror is on disk). `in_memory` stays without a buffer.
3. The refusal `buffer_config_no_effect` then concerns only repositories without a buffer; correct its text, `03-storage.md` §4, the client docs and `CHANGELOG.md`. The live tests assert the refusal for a repository made by `CREATE REPO` (`tests/e2e/tests/11-buffer-config.test.js`, the TypeScript live test, `shamir-e2e`): they get an `in_memory` repository for the refusal and a `CREATE REPO` one for the round trip, also after a server restart where a suite restarts it.
4. Memory: every table now may hold a cache. State the default bound per table and in total for a server with many tables, and whether idle caches are released. If nothing bounds the total, propose, do not build.

Sibling lanes: `drop-removes-data` (renames, held repositories; edits other parts of `admin_db_repo.rs`), `migration-history` (backup, migrations), `export-rest` (buffer settings in the logical export), `replication-identity`, `client-parity`. Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

