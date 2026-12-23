# Brief 2459: small findings that had no task

Task #2459. Agent type: `sh`. Worktree: `leftovers`. Each item is separate; prove it with a test first, and say so if one is already fixed or wrong.

1. **Builder.** `batch.query("r", q.build()?)` and the typed index constructors (`hash`, `vector` and the like) with `batch.op` lose the dictionary silently, and the server then refuses the batch. Change the types so that the loss is impossible or an error at build time, as `unwrap_build` does now. This is a public interface change: `CHANGELOG.md`, all call sites, the guides.
2. **Server.** `support/boot/session_expiry.rs` repeats `SessionCut::end`: call it. `launch_inner` builds its futures on the 1 MiB main thread of a Windows debug build: box them where that matters.
3. **Recovery audit.** A superuser recovery is recorded only in the key audit of the user directory. Record it in the protected server audit log too; look at what `offline_access` (`OfflineAudit`) already offers, it may be done.
4. **Journal of named rows.** Old named rows are read through `NamedJournalBody`, while `NumDto` became numeric only. Check whether a row with numeric `min` or `max` still decodes; fix with a recovery test on bytes of the old form.
5. **Rights.** The right to change schema rules cannot be given to a group. Look at how `Manage` is decided for a table and give groups the same path as the other actions, unless a documented rule forbids it: then document it where a user looks for it.
6. **Rust client.** `resolve_field` and `field_name` do not see the dictionary delivered at login, so a name may be missing after a read. Read both caches.
7. **Replication.** The convergence check of seed and replication does not compare the `_id` of records. Add it on the follower's side.

## Limits

Sibling lanes: `journal-holds` owns `seed/hold.rs`, `retention.rs`, the replication handlers and new operator requests in the clients; `table-identity` owns table names, transactions and `admin_access.rs`; `shlang-strings` owns `crates/wasm`. If an item needs one of those files, leave the item and say so.


## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
Base: the NEXT landing (branch `next-landing`: retention, create_table schema, buffer configuration, scoped reads, engine windows, seed retention, offline commands, table publication, drop-removes-data, client-comfort, background-registry), which is being compiled now. Sibling lanes work at the same time (journal-holds, table-identity, shlang-strings, leftovers): keep to your subject, and name every file you change outside it.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

