# Brief: merge of the numeric-only derive (task #2280) into the combined landing

You work in the worktree `worktrees/numeric-fk-auth-2210`, branch `numeric-fk-auth-2210`: the combined landing (new authorization, database REST, dictionary fence, language additions, API compatibility checks). The orchestrator starts `git merge named-derive-2280` and leaves the conflicts in the tree; you resolve them by editing files. The orchestrator commits.

`named-derive-2280` makes `WireCodec` emit only the numeric form and removes the named emitters. The combined branch added variants and fields to wire types whose named emitters the lane deleted (for example `db_response_named.rs`: modified here, deleted there).

## Goal

The merged tree has the lane's numeric-only derive AND every wire addition of the combined branch. A conflict is never settled by dropping one side: an addition made to a file or function the lane removed is carried into the numeric code (or is shown to have no numeric counterpart to write). After the conflicts, check the files git merged on its own for the same class of error: a new type still deriving or calling a removed named API, a test still naming a removed item, the wire vectors and the TypeScript count tests (`python -I $ARTIFACTS/orch/artifacts/vecmerge.py` at the worktree root resolves vector JSON conflicts and recomputes the counts). Server code and clients that used the named emitters must compile.

## Compile / build / test policy - MANDATORY, highest priority

Rust compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, read every file you merge for imports, signatures and visibility before you report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Read-only git is allowed. To remove a file that must go, list it in the report. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file (`wire/db_message.rs` must not exceed 1000 lines), `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed with the reason.

Report: one standalone message in English: per conflicted file what each side had and how it is joined; checks and results; what you could not verify.
