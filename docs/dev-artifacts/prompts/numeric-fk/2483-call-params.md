# Brief 2483: a call parameter reaches the function with its value

Task #2483. Agent type: `sm`. Worktree: `call-params-2483`, branch of the same name, cut from `landing-5`.

`filter_value_to_query_value` in `crates/engine/shamir-db/src/shamir_db/execute/core/helpers.rs` resolves only literals, arrays and `$query` for the parameters of a `Call`. `$param`, `$fn`, `$expr` and a `$cond` over values reach the function as null with a warning in the server log; a `$query` that finds nothing, or a result kind it does not know, is null as well.

Goal: a parameter has the value that the same expression gets in `bind` of a sub-batch, through the same evaluator, not a second one; what cannot be resolved fails the call with a typed error before the function runs, as `bind` does. Values that depend on a row are refused at batch entry already (`check_rowless_value`), leave that. Keep the shape in which a `$query` result reaches the function today where it is not null, and check every user of a call: functions, procedures, calls inside loops, sub-batches, interactive transactions, scheduled or stored calls. Name each and say how it resolves parameters. Look at `$query` that finds nothing: keep null where `bind` gives null, follow `bind` otherwise.

Your files: `crates/engine/shamir-db/src/shamir_db/execute/**`, `crates/engine/shamir-engine/src/query/batch/**`, `crates/engine/shamir-engine-query/src/query/filter/**`, their tests, `CHANGELOG.md` and the guides where call parameters are described.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

