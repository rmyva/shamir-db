# Brief 2500: a refused batch in an interactive transaction

Task "TX-FAILED-BATCH". Agent type: `sm`. Worktree: `tx-batch-2500`, branch of the same name, cut from `landing-6`.

Found by reading: a batch run in an interactive transaction (`tx_execute`) can be refused after it has staged writes, and the transaction stays usable. A commit then stores half of the batch. Example: `UPDATE` of a referenced field stages the `ON UPDATE` cascade (`query/batch/runner/query_runner/arms_write.rs`, `apply_fk_update_plan`), then the parent update is refused by a validator or a unique index: the children are changed, the parent is not, and the foreign key is broken. The same holds for the earlier operations of a batch whose later operation fails.

1. Prove it with tests first: cascade then validator, cascade then unique violation, two inserts of which the second is refused, a failing loop body, a failing sub-batch, a batch that ends on a time or size limit. Say what the documents promise today and what happens in each case.
2. Goal: after a refused batch, a commit never stores a part of it.
3. Default decision: if the failed batch has staged anything (record writes, index and unique reservations, foreign-key barriers, predicate or read tracking that matters for the commit), the transaction can only be rolled back: further batches and the commit are refused with one clear fault code, before anything runs. A batch that failed before it staged anything leaves the transaction usable. Take a savepoint (undo of exactly that batch) instead only if it is complete for every kind of staged state and cheap; show why.
4. The state must not depend on the client: it holds when the reply is lost, for `tx_commit` over every transport, REST included, and for embedded use of `ShamirDb`.
5. Every client (Rust, TypeScript, Node, shell) names the fault, its action ("roll back and start again") and retryability as the other faults; `client-matrix.md`, the transaction guide, `KNOWN_LIMITATIONS.md` and `CHANGELOG.md` (Breaking) say it. Look for the closed set of fault codes and its drift tests. Search all tests, examples and guides for code that goes on after a refused batch, and list what you found.
6. Implicit (one-shot) transactional batches already drop everything: show it, do not change it.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: what each case did before, the design and why, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
