# Brief 2489: who may read the dictionary, and paths in bind and loops

Task #2489. Agent type: `sm`. Worktree: `dict-rights-2489`, branch of the same name, cut from `landing-6`.

1. **Rights to the dictionary.** Field names are kept per repository, rights can be given per table. `shamir-db/src/shamir_db/execute/admin_meta/admin_interner.rs` needs Read on the store and returns every field name of the repository. Trace how the modes of database, store and table combine, then answer with file and line for each entry that gives or takes names (dump, delta in replies, touch or registration, error texts, subscription frames, replication): (a) can a caller who may read the store but is denied one table learn the field names that only this table uses? (b) can a caller who was given only one table get the names he needs to read and write it, through each client? He could before the numeric ids (`282c6e1d3`).
   A lockout under (b) is a regression: repair it, giving such a caller the names he can use and no more than the design allows. For (a) say what the documents promise (`SECURITY.md`, the guides on access and `field-id-wire.md`). If they promise that names of a denied table stay hidden, repair it; if the design accepts it, state it where an administrator reads about rights, and change nothing else. No new setting.
2. **`$query` paths in `bind` and in the list of `for_each`** are resolved with an empty dictionary (`shamir-engine/src/query/batch/runner/query_runner/arms_read.rs`): a field path into rows keyed by name (aggregates, inserted rows) is an error there and works in a call parameter. Give both the dictionary of the repository that produced the result, as the call has it. Two repositories in one batch: the producer's dictionary counts.

Your files: `shamir-db/src/shamir_db/execute/admin_meta/**`, the access code it needs, `crates/engine/shamir-engine/src/query/batch/**`, `crates/engine/shamir-engine-query/src/query/filter/**`, tests, documentation. Not yours (another agent works there): the four clients, `crates/query/**`, `crates/server/shamir-server/src/engine/subscriptions/**`, `shamir-db/src/shamir_db/execute/core/**`. If a fix needs them, describe it exactly.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

