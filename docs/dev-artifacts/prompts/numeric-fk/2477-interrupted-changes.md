# Brief 2477 (closed connection and fenced runs): what an interrupted change leaves

Task #2477. Agent type: `sh`. Worktree: `drop-removes-data`, at the head of `next-landing`. Continues `2477-rename-rest.md`; the mechanism is `run_to_end` (`execute/core/admin_dispatch.rs`).

1. **Creates and index changes stop with the connection.** `join_set.abort_all()` drops the request's future between two writes. For each of these, establish what is left and what recovers it: create of a database, repository, table, index (regular, unique, sorted, vector and the rest), function, validator; drop and rename of an index; schema changes; bind and unbind; retention and buffer settings; users, groups, roles and login keys; publications, profiles and subscriptions; repair, compaction and storage migration start and commit. Where something stays half done, run it to its end the same way. An index build that nobody waits for must stay cancellable by the existing means, or say that it has none. One rule at one place in the dispatcher is better than a call per handler, if every operation bears it.
2. **A step that changed nothing keeps the database fenced.** A migration step refused by its handler before any effect (a unique index over duplicates, a missing function, a name too long) leaves the run in doubt and the database closed for writes. When the refusal is proved to have had no effect, end the run cleanly: a journal record of the refusal, the fence released, the earlier steps' effects reported as they are, and the operator told which step failed and why. Say precisely what "proved" means for each step (the reconcile code already compares the pre-state), and how the next `plan`, `apply` and `apply_next` treat such a run: the corrected body must be able to continue. If the journal format needs a new event, follow its version rules. Old journals still resume.
3. **Cheap early refusals** the preflight does not know yet: a missing function or validator to alter, rename or unbind; a store name too long; rules the schema parser rejects; an old index name shared by two kinds.
4. **A publication or profile created during a migration** that names a table of that database is refused with a retryable code while the run holds its fence.

Clients and shell: new codes and outcomes in the action tables, in every client and in `07-operations.md`.

Sibling lanes: `migration-history` (schema rule literals), `replication-identity` (subscriptions), `client-parity`, `export-rest`, `repo-buffer` (`CREATE REPO` backend). Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

