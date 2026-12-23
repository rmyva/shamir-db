# Brief: offline commands, findings of the security review (task #2467)

Attacker: the service account that owns the data directory or its parent. The owner's rule "nothing postponed" holds: fix all of them.

1. BLOCKER. A root `backup` or `restore` creates root-owned set-uid files: the copy keeps the source's full mode (`backup/offline/copy_gate.rs`, `backup/offline.rs`). Mask to `0o777`, create snapshot and staging directories `0700`, old snapshots on restore included. Look for every other place that copies a mode.
2. HIGH. `enter_as` chooses the account from the RESOLVED path, while the commands then use the unresolved one, and the link check is a third lookup: flipping `P/data` between a directory and a link keeps root inside the attacker's tree. Resolve once, derive the account from that chain, refuse unless every directory above the data is root's or the chosen account's, and hand every command only the resolved path.
3. HIGH. `backup` as root can be led to write outside the target and to read root-only files. It works as the data's owner like the others; the target must be writable by it; the error says what to do. This changes root backup jobs: document it.
4. MEDIUM, Windows. A junction at the data directory or target itself is followed; `restore` staging is unprotected. Refuse a reparse point there, hold the entry without delete sharing, refuse an elevated restore or import into a parent another account can write.
5. LOW. Mixed ownership: with a root-owned `users/` only three directories are checked; apply the all-children check. Quarantine release and recovery can miss the server log when the process dies in between: write an intent entry first; recovery opens the audit before it touches the token record. A restore of an older format is recorded by `format-migrate` or the first start.

Each fix has a test that fails today where it can run without root; list those that cannot.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
