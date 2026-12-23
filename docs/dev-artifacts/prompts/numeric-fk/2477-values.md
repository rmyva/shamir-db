# Brief 2477 (values): the same value is stored and counted the same way

Task #2477, the last lane of landing 3. Agent type: `sh`. Worktree: `migration-history`, at the head of `landing-3`.

1. **Large integers depend on the kind of write.** Above `i64::MAX` an insert stores a number, an update and an upsert store text (found by reading). A bound, a comparison, an order, an index and a unique check then treat the same value in two ways. Follow every write path (insert, update, `set`, upsert, `on_conflict`, `for_each`, stored procedures, cascade, defaults, logical import, replication, storage migration) from the wire to the stored bytes and make all of them store one form. Say what happens to rows already stored as text: how an operator finds them, and that nothing converts them silently.
2. **Fields typed `dec` or `set` accept nothing but null,** because a record cannot hold either: a decimal arrives as text, a set as a list. Let `dec` accept a decimal written as text (exact, one canonical spelling for comparison, bounds and unique) if the validator and the index can do that consistently; refuse the type `set` in a new rule with a clear message. If `dec` cannot be made consistent within this lane, refuse it in a new rule too and say what is missing.
3. **The record counter and concurrent deletes.** Two `Snapshot` transactions that delete the same record may each subtract one, and a counted-once table may receive a late increment of a commit that was applied before the scan (`TableManager::settle_count`, `RecordCounter`). Prove or refute both with tests that control the order; the count equals the number of live records after every interleaving.
4. **An insert row that is exactly `{f64: number}`** is read as a boxed float in TypeScript and Node, while an update reads it as an object. One reading for both, documented.

Clients, shell, guides and `CHANGELOG.md` follow. Nothing else joins this lane: name further findings in the report.

Sibling lanes: `drop-removes-data` (interrupted changes, writing batches), `replication-identity` (rights of streams), `client-parity` (Node methods, batch outcome), `next-ci-fixes` (tests). Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `landing-3`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

