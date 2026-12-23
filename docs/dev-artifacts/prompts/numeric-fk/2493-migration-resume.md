# Brief 2493: a resumed migration does not repeat what was carried over

Task #2490. Agent type: `sm`. Worktree: `migration-2493`, branch of the same name, cut from `landing-6`.

Found by an independent review, by reading. `SM` is `crates/engine/shamir-db/src/shamir_db/execute/admin_db/schema_migration`.

A corrected run carries over the operations that an earlier refused run had finished: `SM/apply/effects/stop.rs` writes Intent and then Complete for each. A stop between the two leaves a pending Intent. The resume (`SM/apply/apply_operations.rs`) reconciles it as if nothing after it had run (`later = &[]`), although the later carried operations are already in effect:

- `[rename a→b, rename b→c, refused]`, corrected run stopped at operation 0: `a` and `b` are both absent, the answer is `in_doubt` for good and the database stays fenced.
- `[create t, rename t→u, …]`: `t` is absent, the resume creates an empty `t` again, the next carry check fails, the run ends as "refused and changed nothing" with an extra `t`, and every retry fails until somebody removes it by hand. The same with an index and with a function.

Prove it with a test that stops exactly there (a failure of the journal write between the two appends, or the seam that exists). Then repair it: a carried operation is never executed again and never judged without what follows it. The simplest right form is probably that the carry over is one journal record, or that its Intent says that it is carried; choose what an older journal in the same format allows, and say what a journal written before this change does on resume. Then walk through every other place where a stop between two journal records or between an effect and its record is judged with a partial view, for each kind of operation. Report each place you checked.

Documentation where a user sees it, `CHANGELOG.md`.

Your files: `SM/**`, the migration journal store, their tests, documentation.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

