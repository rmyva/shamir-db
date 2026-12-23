# Brief 2383: lists in the `shamir` language (L-C)

Task #2383, step L-C. Agent type: `sh`. Worktree: `shlang-strings`, at the head of `next-landing` with your L-A step merged.

Read section C of `docs/dev-artifacts/design/shamir-lang-v2-expressiveness.md`, lane L-C of `docs/dev-artifacts/reports/2026-12-21-plan-shamir-lang-v2.md` and the decision report.

## Work

1. `push`, list `+` (same element type only), `slice` for lists beside the string form, `set_at`, `reverse` (list and string), `sort`, `keys(record)`. All return a new value; nothing is changed in place.
2. `sort` accepts orderable element types only (`T003` otherwise), checks the 100 000 element limit before it sorts and charges O(n log n) work. `keys` gives the canonical sorted names. Bounds errors are compute errors of kind 2. Allocation goes through the existing cap.
3. No new host import and no dependency. Follow the conventions of L-A: guest helpers under `back/runtime`, work charged by loops, limits checked before allocation.
4. Tests: each operation against an independent Rust reference with fixed and seeded data, empty lists, `i32::MIN` and `i32::MAX` indexes, nested element types, limit and limit + 1; deterministic double compilation; malformed sources never panic.
5. The decision report excludes regular expressions; you exposed the five fixed-pattern `validate::is_*` predicates by brief. Record in the design that the exclusion covers patterns supplied by the caller.
6. Design, guide page, `CHANGELOG.md`.

## Limits

Only `crates/wasm/*`, their tests, the language pages and the design. No lambda: that is the next step.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

