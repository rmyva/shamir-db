# Brief 2383: lambdas and combinators in the `shamir` language (L-D)

Task #2383, step L-D. Agent type: `sh`. Worktree: `shlang-strings`, at the head of `next-landing` with L-A and L-C merged.

Read section D of `docs/dev-artifacts/design/shamir-lang-v2-expressiveness.md`, lane L-D of `docs/dev-artifacts/reports/2026-12-21-plan-shamir-lang-v2.md` and the decision report.

## Work

1. A lambda is allowed only as a direct argument of `map`, `filter`, `fold` and `sort_by`; anywhere else it is `T001`. It becomes an anonymous helper called directly: no function values, no table, no indirect call.
2. Captures are references to immutable outer cells. Capturing a `let` that is assigned again is `T001`. A database or other effectful call inside a lambda is `T007`.
3. `|x|` against `||`: existing logical-or expressions keep their meaning.
4. `map` and `filter` allocate their result once, not one copy per element. `sort_by` reuses the merge sort; a comparator that is not transitive gives a deterministic, unspecified order. Limits of code size, function count and fuel hold, with typed errors.
5. Then the growth of a list built by `push` in a loop, your open question 1: give lists spare capacity so that the common loop does not copy every version, without changing the value semantics (an older version must never see a later element). If the design does not allow it safely, say why and stop at the measurement.
6. Tests: each combinator against an independent reference; captures of every kind; nesting; empty lists; hostile sources; deterministic double compilation; memory of a `push` loop before and after.
7. Design, guide page, `CHANGELOG.md`. The new names are reserved, as you recommended.

## Limits

Only `crates/wasm/*`, their tests, the language pages and the design.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

