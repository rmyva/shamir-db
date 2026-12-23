# Brief: eight library tests (task #2307)

The Ubuntu library tests of the combined landing (commit 1253176ec) failed 8 of 14274. Sibling lanes own the integration, login, stack, shell and live failures.

For every failure decide first whether the PRODUCT or the TEST is wrong, and say why. A wrong product is fixed in the product. A test is changed only when an intended change of this landing made its expectation obsolete (name the commit); it must keep testing the same thing. Then look for the same mistake in places the failing tests do not reach: other tests, all clients, examples, documentation.

The launch message names the log files (outside the repository).

## Group

1. `wire_fault_tests::member_ten_and_fault_maps_refuse_invalid_forms`: a form `[81 00 56]` is accepted now. Strict decoding is a protocol promise: find what made it valid.
2. `removal_register_tests::slot_manifest_freezes_every_root_slot_and_tombstone`: 133 slots, 129 frozen. Prove that the four are additions and that no slot was moved or reused, then freeze them.
3. `auth_keys_tests` (3): `PermissionDenied` where `AccessDenied` was expected. Decide which code the protocol pages and the clients' action table promise.
4. `commit_visibility_policy_tests::pending_commit_*`: which code the second commit answers now, and whether a client reacts rightly to it.
5. `server_limit_policy_tests::server_policy_rejects_nesting_*`: the code `NestingTooDeep` (#2335) replaced `Validation`.
6. `bootstrap_rotation_changepw_tests::change_password_still_works_*`: `session_expired` instead of a response. Find out whether a real session can meet this.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
