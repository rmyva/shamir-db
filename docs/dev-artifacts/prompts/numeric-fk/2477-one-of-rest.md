# Brief 2477 (one_of rest): a schema rule that accepts anything

Task #2477. Agent type: `sh`. Worktree: `migration-history`, at the head of `next-landing`.

1. **A map inside `one_of` is stored as `null`** (`execute/admin_ddl/schema_codec.rs`, `DVal` to `QueryValue`). The rule then seems to accept `null` and every map, from every client. Prove it with a test. Then look at the whole conversion in both directions: which other values (nested lists, bytes, dates, decimals, big integers, floats) turn into `null` or another value without an error, in `one_of`, `default`, `min`, `max` and `compare`. Nothing may be stored that differs from what was sent: compare maps properly if the membership set and the catalogue can hold them (keys are field ids; the comparison is on ids at every depth), otherwise refuse with a clear code before anything is stored. Choose the smaller correct one and say why. A migration journaled before this change that contains such a value must still resume.
2. A rule stored by an earlier version already holds the `null`: say how an operator finds it and what the server does with it at start (a warning naming table and path is enough; do not change stored rules silently).
3. **`repos_created_during` counts in-memory repositories,** while the snapshot counts only those with files (`backup_online/adapter/port.rs`, `registry/core.rs`). Count the same set on both sides.

Clients and the shell: the same refusal or the same acceptance everywhere, with documentation in the schema guide.

Sibling lanes: `drop-removes-data` (renames, `catalogue_preflight.rs`), `client-parity` (clients' builders: field rules in `create_table` that lose their scope), `replication-identity`, `export-rest`, `repo-buffer`. Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

