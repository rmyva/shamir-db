# Brief 2383: strings in the `shamir` language (L-A with SHL-FUNC-STR)

Task #2383, step L-A. Agent type: `sh`. Worktree: `shlang-strings`.

Read first: `docs/dev-artifacts/design/shamir-lang-v2-expressiveness.md` (section A), `docs/dev-artifacts/reports/2026-12-21-decisions-shamir-lang-v2.md` (binding, questions 3, 4, 5 and 6) and lane L-A in `docs/dev-artifacts/reports/2026-12-21-plan-shamir-lang-v2.md`. Steps before this one are merged: struct and type declarations, literal tables (T012), recursion behind an option, the numeric guest and the function call boundary (SHL-FUNC-ABI: the single host import for funclib calls, qualified names). Look at what exists before writing; the plan's file list predates those merges.

## Work

1. `+` for string and bytes, family-checked at compile time; mixing families is `T003`. The size cap is checked before allocation, and the work is charged to fuel.
2. Code points everywhere for strings: `len(s)`, `s[i]` (a one-code-point string, out of range is a compute error of kind 2), `slice` and `substring`; `byte_length` keeps bytes. This is a decided breaking change: record it in the design document and the guide.
3. SHL-FUNC-STR: expose the reviewed string functions of funclib under their qualified names, through the existing import and signature table. Review the five `validate::is_*` functions that use fixed internal regular expressions (marked staged): expose those that are bounded and deterministic, keep the others staged with the reason. A NULL argument raises kind 2.
4. Tests: each operation against an independent Rust reference, with fixed and seeded random UTF-8 (combining marks, 4-byte characters, empty, boundaries 0, limit, limit + 1); byte-exact agreement of exposed functions with the funclib registry; the ledger test names every category as exposed, staged or excluded; malformed sources never panic; double compilation is deterministic.
5. Guide pages that show the language, and `CHANGELOG.md` (breaking).

## Limits

Only `crates/wasm/*`, their tests, the language pages and the design. No new dependency in the compiler (a source scan pins them). No list operation and no lambda: those are the next steps.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: the NEXT landing (branch `next-landing`: retention, create_table schema, buffer configuration, scoped reads, engine windows, seed retention, offline commands, table publication, drop-removes-data, client-comfort, background-registry), which is being compiled now. Sibling lanes work at the same time (journal-holds, table-identity, shlang-strings, leftovers): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

