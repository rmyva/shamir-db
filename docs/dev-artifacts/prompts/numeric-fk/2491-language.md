# Brief 2491: five defects of the shamir language guest and compiler

Task #2488. Agent type: `sm`. Worktree: `lang-2491`, branch of the same name, cut from `landing-6`.

Found by an independent review, by reading. `lang` is `crates/wasm/shamir-lang/src`. Check each, then repair it:

1. **High.** A touch moves the guest's dictionary watermark to the live maximum of the server although the reply holds only the names asked for (`lang/back/emit/support/db/dict.rs`, merge, touch and lookup; the server side in `shamir_db/db/db_gateway/facade.rs`). A field that another client registered before is then never fetched, and the procedure fails after its batches have committed. The Rust SDK does not move the watermark on a touch (`crates/wasm/shamir-sdk/src/api/dictionary.rs`); the guest follows it.
2. **Medium.** The guest probes the length of a refresh or touch reply and fails when the dictionary grows before the fetch. It must retry with the new length, a bounded number of times, as the SDK does. Look at every import that is called twice this way.
3. **Medium.** `==` and `!=` with a `null`-typed side skip the evaluation of an operand in silence, and with it its effects (`lang/back/lower/expressions/expr.rs`). Both sides are evaluated, left first, always; look for other places that drop an operand (`&&`/`||` by design, `if` on constants, unused results).
4. **Low.** `T? == T`: the checker accepts it, the lowering ends in an internal error. Make it compile with the obvious meaning (null is unequal to a value).
5. **Low.** `let x: i32 = -2147483648;` ends in an internal error. It is a valid literal.

For 4 and 5 look for other programs that the checker accepts and the lowering refuses; an internal error for a user's program is a defect. The differential tests against the interpreter exist: extend their generator with nullable equality, null-typed calls and the borders of the integers if they lack them.

Your files: `crates/wasm/shamir-lang/**`, `crates/wasm/shamir-sdk/**`, `crates/wasm/shamir-wasm-host/**`, tests, the language guide, `CHANGELOG.md`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

