# Brief 2477 (rename rest): what a refused or finished rename leaves behind

Task #2477. Agent type: `sh`. Worktree: `drop-removes-data`, at the head of `next-landing`.

1. **A migration that renames a table named by a publication or a replication profile.** `RENAME TABLE` now refuses it (`ensure_table_unnamed`, `repl_binding/validate.rs`). Inside a schema migration the refusal comes during the run, after journaling, and leaves the database fenced. Judge it in `schema_migration/apply/catalogue_preflight.rs` with the other early refusals: before any journal byte, for `plan` and a fresh `apply`, same code, and the holder named only to a caller who may list replication (`holder_error_mapper`). Follow names through the body: a table created by the body is named by its final name. Look for any other refusal of the DDL handlers that the preflight does not know yet, and list what you find.
2. **`RENAME REPO` leaves validator bindings under the old repository name** (`db/repo/table` strings), in the live registry and in the catalogue. `RENAME DATABASE` re-keys both (`rename_database_bindings`, `rekey_validator_bound_in_catalogue`). Do the same for a repository, inside `move_repository_rows`, so a start after a crash finishes it too. Check what `RENAME TABLE` does with them. Look for other places that keep a repository or table name as text: grants, retention, buffer settings, function bindings, wire-table registry, subscriptions.
3. **Two missing tests:** the server starts while a repository is held (its other databases work, `default` is not recreated over held rows), and `doctor --db NAME --apply` run as the command repairs it and the data is there after the next start.

Sibling lanes: `migration-history` edits `catalogue_preflight.rs` too (index and table renames, the final check of a run): keep your change there small and separate. `replication-identity`, `client-parity`, `ts-live-browser`: do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

