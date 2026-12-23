# Brief 2488: names a client cannot resolve, and names of admin replies

Task #2488. Agent type: `sm`. Worktree: `names-2488`, branch of the same name, cut from `landing-6`.

Found by an independent review, by reading. Check each:

1. **High. A subscription filter on a field nobody has written yet is frozen as "no such field".** A caller without the right to register names subscribes with `eq(status, "paid")` before `status` exists: the client lowers the name to the id `u64::MAX` (TypeScript and Node `core/support/dictionary/numeric/session.ts`, Rust and shell `shamir-client/src/interner_cache/named/learn.rs`), the server compiles that id for good, and no push ever comes; `ne` and `not_exists` pass every row. A one-time read is right that way, a live subscription is not. Decided: the client refuses such a subscription with its typed error for an unknown field, naming the field and saying that no record has it yet, for the source filter and for every name inside the `deliver` body; a subscription resumed or sent again after a reconnect is treated alike. Reads keep their behaviour. The server refuses the reserved absent id in a subscription, so that another client cannot make the same mistake. Correct the comment in `subscriptions/filter/filter_eval.rs`. Put the limitation into `KNOWN_LIMITATIONS.md` and the subscription guide with what to do (write one record first, or subscribe as an account that may write).
2. **Medium. The Rust client returns admin replies as bare lists** (`["t", "main", true, false]` for `create_table` through `execute_named`), where TypeScript and Node put the names back (`service-records.ts`). The server sends arrays since the numeric ids (`shamir-db/src/shamir_db/execute/core/helpers.rs`). Give the Rust client (and the shell where it prints them) the same names, from one table that the server and the clients cannot drift apart from: look at how the shared vectors or generated tables of the wire dictionary do it before inventing anything.
3. **Low. `create_index` with `if_not_exists` on an existing sorted index** answers values that the client cannot tell from a creation (`service-records.ts`). Make the reply unambiguous on the server and read it right in all clients.

Then look for other replies and requests where a client of one language names, drops or defaults something the others do not.

Your files: the four clients, `crates/query/**`, `crates/server/shamir-server/**`, `shamir-db/src/shamir_db/execute/core/**` and the handlers that build the index reply, tests, documentation. Not yours (another agent works there): `shamir-db/src/shamir_db/execute/admin_meta/**`, `crates/engine/shamir-engine/src/query/batch/**`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

