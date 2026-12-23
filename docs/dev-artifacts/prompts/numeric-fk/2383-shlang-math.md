# Brief 2383: math functions and the recursion decision in the `shamir` language

Task #2383, steps SHL-FUNC-MATH and recursion. Agent type: `sh`. Worktree: `shlang-strings`, at the head of `next-landing`: strings (L-A), lists (L-C) and lambdas (L-D) are merged. Read the last sections of `docs/dev-artifacts/design/shamir-lang-v2-expressiveness.md` and `shamir-lang-design.md`, questions 4, 5 and 7 of `docs/dev-artifacts/reports/2026-12-21-decisions-shamir-lang-v2.md`, and how L-A exposed the string functions (`crates/wasm/shamir-wasm-host/src/builtin/scalar_call/`, `crates/wasm/shamir-lang/src/sem/check/builtins/scalar/`).

1. **SHL-FUNC-MATH.** Expose the reviewed `math` functions of funclib under their qualified names. Review each for determinism across platforms (a floating point result that depends on the platform's libm stays staged, with the reason), for overflow, NaN and infinities, and for a bounded result. Extend the kinds of arguments and results only as far as the functions need, `f64` and `bool` arguments included if a reviewed function takes one: a bool argument has no proof yet, so its first use needs one.
2. The remaining categories of the ledger: for each function still staged, one line saying what it waits for.
3. **Recursion** is behind an option that is off. The decision asks for CI evidence before it is turned on: a worst-case frame at the allowed depth of 128 must not reach the native stack limit on Linux, Windows and macOS, in debug and release, through direct, mutual and lambda recursion. Write those tests so that they run in CI with the option on, whatever its default is. Do not change the default; say in the report what a green run would prove and what it would not.
4. Byte-exact differential tests against the registry with fixed and seeded values, boundaries included; the ledger test; design, guide page, `CHANGELOG.md`.

Only `crates/wasm/*`, their tests, the language pages and the design.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

