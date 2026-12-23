# Brief 2482: an index is read only while it is complete

Task #2482. Agent type: `sm`. Worktree: `index-life-2482`, branch of the same name, cut from `index-answers`.

Known from reading code; check each:

1. **`doctor repair`** (`repair_admitted` in `crates/engine/shamir-engine-table/src/table_manager/diagnostics/doctor.rs`) drops every index and builds it again. Writers wait at the barrier; readers do not. Sorted indexes are registered first and filled afterwards, so a read between the two may take a partly filled index and lose rows. Check regular, unique and `index2` kinds as well, and what a failure or a stop in the middle leaves: a definition must not be lost, a partial index must not be served after a restart.
2. **A delete between the creation of an index and a restart**: a read at an older version through that index after the restart is said to miss the row that was deleted later. Not proven. Prove or refute it with the exact sequence; look at the row proof (`since`) of loaded indexes.
3. **A read from inside a write** that proves an index may wait for the writers, itself among them. Find out if it can stop for good or only wait; a possible deadlock is repaired, a bounded wait is described.

Goal: a read never takes an index that is not complete for the version it reads; it falls back to the scan. Use the existing `Building`/`Ready` state and the create path instead of a new mechanism; no new setting, no new key format, no wire change. `CHANGELOG.md` and `KNOWN_LIMITATIONS.md` where a user sees the change.

Your files: `crates/engine/shamir-engine-table/src/table_manager/**`, `crates/index/**`, their tests, documentation. Not yours (another agent works there): `crates/engine/shamir-engine-table/src/read/**`, `crates/engine/shamir-engine-query/**`. If a fix needs them, describe it and leave it.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

