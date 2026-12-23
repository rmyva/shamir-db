# Brief 2383: what recursion waits for

Task #2383, last step. Agent type: `sh`. Worktree: `shlang-strings`, at the head of `next-landing` with the math step merged. Your report on that step is accepted; its open questions become this work.

1. **Stack use of non-recursive functions.** They have no frame limit, can exhaust the native stack, and the user reads "call depth exceeded". Give every function the frame limit, or a bound that fits the longest admitted call chain, checked at compile time with a typed error that names the function; a stack trap that still happens gets a message of its own. Existing sources of a normal size keep compiling: measure the suites' and guide's examples against the limit.
2. **Funclib loses tiny values:** `floor(-1e-30)`, `ceil` of a tiny positive value, and `sqrt` below `1e-20` are wrong for queries too (`$fn`). Fix them in `crates/query/shamir-funclib` with exact tests, then drop the refusals in the `shamir` host where the registry is now right. If a stored functional index can hold a value computed the old way, say what happens to it and document it.
3. **Evidence in CI:** the recursion tests run in release on Linux, Windows and macOS. Put them into a scheduled workflow that already covers those systems, or a small new job in it, not into the pull request matrix. Keep `edges.toml`, the workflow gates and their Python tests consistent. A run that got no macOS machine must be visible as missing, not as green.
4. Do not change the default of recursion.

`crates/wasm/*`, `crates/query/shamir-funclib`, the workflow and its gates, the language pages, `CHANGELOG.md`.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

