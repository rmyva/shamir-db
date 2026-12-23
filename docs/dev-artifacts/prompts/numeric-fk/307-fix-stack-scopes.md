# Brief: stack overflow, undeclared dictionaries, validator codes (task #2307)

The full CI matrix of the combined landing (commit 1253176ec, Ubuntu, debug build) failed 37 of 1831 integration tests, and the live TypeScript run failed 4. This lane owns the group below; three sibling lanes own the others, so touch only what your group needs.

For every failure decide first whether the PRODUCT or the TEST is wrong, and say why. A wrong product is fixed in the product. A test is changed only when an intended change of this landing made its expectation obsolete (name the commit); it must keep testing the same thing. Then look for the same mistake in places the failing tests do not reach: other tests, all clients, examples, documentation.

The launch message names the log files (outside the repository).

## Group

1. `tokio-rt-worker` overflows its stack (SIGABRT, debug build) in `stored::migration::database_manager_migrates_tables_*`, `stored::migration::migration_checks_and_creates_artifacts_*`, `granted_rights::compiling_source_*`, `nesting_limits::nested_batches_*`. A remote request must not be able to abort the server: find the oversized or recursive futures on these paths (batch execute, schema migration plan/apply, function create), box them at the right places, and judge the margin of the default 2 MiB worker stack at the nesting limits, in debug and in release. Raising the stack size alone is no fix.
2. `unknown_repo_scope` (seen as `invalid_request`): the dictionary fence refuses field ids sent without their scope. `granted_rights::schema_rules_*` (set a rule), `ops::data::write_refusals` (create indexes) and `crates/server/shamir-server/examples/reference_fixture.rs` (table DDL) build DDL whose builder does not declare the dictionary. Decide where it belongs: if a user of the Rust client meets the same refusal with the ordinary DDL builders, the builder declares the scope. Check TypeScript, Node and shell for the same hole. `Batch::query(q.unwrap_build())` loses the scope of a query in the same way: make that loss impossible or loud.
3. `validators_e2e` (2): two faults with code 6 expected, one is 91 now. Find the commit that changed it and which is right.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
