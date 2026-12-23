# Brief: granted rights hardening (task #2307, security findings H1, M1, L2)

1. H1. The right on `compiler://` lets its holder send RUST source over the network. The macro scan (`crates/wasm/shamir-wasm-host/src/compile.rs`) is not a sandbox: a macro indirection, `use core::include_str as s;` or `#[path = "/abs/file"] mod x;` reads any host file the server account can read. For a non-superuser the granted right covers only the in-process language: `lang = "shamir"` for create and check, directly and in migrations. Rust source and validators from Rust source stay superuser-only over the network. Do not try to repair the scan. Correct the stale default mode in the comment of `compile.rs` (it is 0o700) and the guide tables.
2. M1. A table owner can add a foreign key to ANY table of the repository: inserts then probe the values of a table the owner may not read, and `restrict` blocks deletes there. `validate_fk_indexes` (`admin_schema.rs`) must require `Manage` on the referenced table too, for the direct operations and the migration path; the refusal must not reveal whether the table or the index exists.
3. L2. The schema-rule preflight of a migration checks the name before the body's renames (`rename mine->tmp`, `rename victim->mine`, `set_table_schema mine`). Follow the renames first, then check the table that really bears the name, so that the refusal comes before any journal intent.

Tests for each: the refused case, the allowed case, and why the test fails today. The rust source refusals need no toolchain.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.
