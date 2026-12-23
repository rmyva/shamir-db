# Brief 2477 (constraints rest): a schema rule that is accepted and never checked

Task #2477. Agent type: `sh`. Worktree: `migration-history`, at the head of `next-landing`. Continues `2477-one-of-rest.md`. The rule: what the server accepts, it enforces; what it cannot enforce, it refuses when the rule is set.

1. **Constraints that do not fit the type of the field** are accepted and ignored: `min`/`max` on a decimal or a string, `unsigned` on a float, `len` on a number, and every other pair. Make the table of all constraints against all types (with `any`, unions, arrays, nested paths, every `format` and `scalar`). Implement the bounds of decimals and big integers if the comparison exists; refuse the rest with `bad_schema`, naming the field and the constraint.
2. **`$param` as a default** is stored and never applied, because a parameter lives in one request: refuse it, and change the test that expects it.
3. **`one_of: []`** means "no restriction" although it reads "nothing is allowed": refuse it when the rule is set.
4. **Stored rules of this kind** keep working as they do today after an upgrade; the start names them once, like the stored `null`. A journaled migration that contains one still resumes. A replica, a logical import and a restore take a schema of an earlier server: say what each does and test one.
5. **TypeScript record values:** a `Date`, `Map` or `Set` in an insert, update, `set` or filter may be encoded as `{}`. Check every place a value is lowered; refuse with the same clear error as in a schema rule, or encode it where a wire form exists. The same for Node objects with `toJSON` or a class instance; say what Rust and the shell do.

Clients, the shell and `07-operations.md` ("Schema rules: what is stored") follow.

Sibling lanes: `client-parity` (Node methods and their type declarations), `drop-removes-data` (fenced migrations, writing batches), `repo-buffer` (counts, caches). Do not touch their subject.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: `next-landing`. Name every file you change outside your subject.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

