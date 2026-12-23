# Brief 2476d: live failures and two review findings of landing 2

Task #2476. Agent type: `sm`. Worktree: `next-ci-fixes`, at the head of `next-landing`. Landing 2 is frozen: only these repairs, as small as they can be. The CI run was made on `5cd45242c`; `8ba5b6773` and `950929194` came after it.

Logs of the run (outside the repository, read only) are in the folder the task message names: `ci5cd4_nodee2e.log`, `ci5cd4_tse2e.log`.

1. **`21-connection-matrix.test.js`, "matrix server starts with five listeners".** The helper now also reports the REST port (`2a7548e59`), the expected list does not name it.
2. **`26-node-parity.test.js`:** four failures: the subscription (probably repaired by `8ba5b6773`, check), `db(name)` with `invalid_request`, the signal case with `unknown_table` (perhaps a consequence of the one before), REST `request` with `invalid_request`. Find for each what the server refused and why. If the client builds a wrong request, repair the client in TypeScript and Node; if the test is wrong, the test.
3. **`.github/actions/offline-account-switch/switch_check.py`:** `replication-seed-export` of `default.main` succeeds, `replication-seed-install` then refuses its own artifact with `invalid seed receipt` (`shamir-engine-repo/src/seed/install/receipt.rs`). Probably `source_version == 0`: a repository nobody committed to. An export must not produce an artifact that cannot be installed. Choose between accepting an empty source through the whole path (bookmark, resume, follower) and refusing at the export with a clear message; prefer the first only if the path is short and you can show it is correct. The script then exports a repository with the content it needs. Read the rest of the script against the product too: nothing after this step has ever run.
4. **A partly applied batch called repeatable (review, medium).** `schema_migration_in_progress` is treated as given only before any operation. The server also gives it in turn to an administrative operation aimed at another database, and to one whose migration began after the entry check (`schema_migration/fence.rs`, `admin_dispatch.rs`). A batch with an administrative write must not trust this code; check the other codes of the same list for the same mistake. Rust (`receipts/client_action.rs`), TypeScript (`client/api/repeatable.ts`), Node (uses the TypeScript code), `client-matrix.md` if it says otherwise.
5. **`TxExecute` with administrative operations (review, low).** Those commit at once, but the refusal is classified as if the batch only staged. Same files.

Tests for 4 and 5 in both languages; for 3 where the refusal or the acceptance is decided.

Do not touch: integer values and index lookups (the orchestrator does that now), anything of landing 3.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

