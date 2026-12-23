# Brief: connections closed before the login (task #2307)

The full CI matrix of the combined landing (commit 1253176ec, Ubuntu, debug build) failed 37 of 1831 integration tests, and the live TypeScript run failed 4. This lane owns the group below; three sibling lanes own the others, so touch only what your group needs.

For every failure decide first whether the PRODUCT or the TEST is wrong, and say why. A wrong product is fixed in the product. A test is changed only when an intended change of this landing made its expectation obsolete (name the commit); it must keep testing the same thing. Then look for the same mistake in places the failing tests do not reach: other tests, all clients, examples, documentation.

The launch message names the log files (outside the repository).

## Group

The server closes a connection before its login challenge ("server closed before challenge", "read key login challenge: PeerEof", shell `connection_failed`), always after earlier successful logins of the same test:
`auth::bootstrap_password_tests`, `auth::superuser_tests::a_start_under_another_name_adds_no_second_superuser`, `ops::session::revocation::revoking_a_key_*`, `change_password_keys_e2e` (4), `key_login_e2e`, `superuser_recovery_e2e` (login of bob), `shell_tests::accounts`, `shell_tests::catalogue_ops::shell_manages_functions_and_validators`.
Find the one mechanism (a limit on connections or handshakes per address, a budget not given back, a listener state) and say whether an ordinary user on one machine or behind one NAT would meet it. A limit that is right for production stays; never weaken it to please a test.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
