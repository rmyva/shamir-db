Lane of the field-id wire program (numeric FieldId/OpSlot/ScopeTable; design docs/dev-artifacts/design/field-id-wire.md and field-id-dictionary-delivery.md are the oracle, read the sections your task names). THIS worktree is based on the integration head numeric-fk-int-2210, which compiles and passes fmt and clippy -D warnings --all-targets. EVIDENCE: the first real Rust test run of this program (GitHub CI of the draft PR, full tier) was red: integration 383 of 1808 failed on Linux and 372 of 1796 on Windows (the same classes on both), lib 392 of 13970 on Windows. The classes below come from that log. You cannot execute anything (builds and tests are banned for you): you work from source, the design and the excerpts; the orchestrator runs the gates (fmt, clippy, layout) and may run narrow tests. OWNER DECISION: backward compatibility may be broken freely; the Rust numeric codec and DTOs under crates/query/shamir-query-types are authoritative; adapt implementation AND tests; never weaken an assertion; never raise a timeout to hide a hang. FILE OWNERSHIP: the WRITE SET of your brief is the only thing you may edit; everything else is READ-ONLY; other lanes run in parallel on disjoint write sets (token removal lanes delete the token clients/servers: never touch token files). If you need a change outside your write set, say so in the final report. TIME BOX: about 45 minutes. Finish with the final message.
LANE unixrev - compile review of the code that only Linux and macOS compile (task #2328, CI follow-up).
PROBLEM: the orchestrator gates (fmt, clippy -D warnings --all-targets) run on WINDOWS, so every item behind `#![cfg(unix)]`, `#[cfg(unix)]`, `#[cfg(not(windows))]`, `#[cfg(target_os = "linux")]`, `#[cfg(target_os = "macos")]` or `#[cfg(any(...))]` of those is NEVER compiled locally. The first full CI run on Linux failed to COMPILE `shamir-db (lib test)` because of exactly such a file: `replication_seed/tests/lifecycle.rs` (whole file `#![cfg(unix)]`) imported two helpers that had been removed from `validation.rs` and compared fields of different types (`Option<String>`, `Option<[u8; 16]>`, `Option<u64>`) in one array literal (both already fixed by the orchestrator). The same class of error may hide in every other platform-gated region that the lanes edited blind.
TASK: for EACH file in the list below, find every region compiled only on Linux/macOS (and also every region compiled only on Windows, as a second priority) and prove by reading that it type-checks against the CURRENT code: (a) every `use` path and every called function, method, struct field and enum variant exists with that exact name, visibility (`pub(super)`, `pub(crate)`) and signature; (b) argument and return types match (typed rows, `Option<T>` versus `T`, `&str` versus `String`, `u64` versus `u32`, reply DTOs of crates/query/shamir-query-types: read their current struct definitions); (c) every helper that a gated file imports from an UN-gated sibling still exists, and every helper that is now used only by gated code carries the same gate so Windows does not report it dead (`#[cfg(unix)]` on the helper and on its imports); (d) a test that asserts the OLD named or map-valued admin reply shape (the numeric wire replaced them with typed reply records: ids 8, 11, 12, 15, 16, 17, 20, 26 and now 27; `QueryRecord::TypedReply`) is rewritten to the typed shape. Fix what is wrong in place. When a file is fine say so in one line.
FILES (all in your write set, nothing else):
  crates/client/shamir-client/src/tests/auth/auth_ok_hints_tests.rs
  crates/devtools/shamir-e2e/tests/matrix/common.rs
  crates/devtools/shamir-e2e/tests/smoke_local.rs
  crates/engine/shamir-db/src/shamir_db/execute/replication_seed/tests/binding_open_refusal_tests.rs
  crates/engine/shamir-db/src/shamir_db/execute/replication_seed/tests/binding_scope_tests.rs
  crates/engine/shamir-db/src/shamir_db/execute/replication_seed/tests/lifecycle.rs
  crates/engine/shamir-db/src/shamir_db/execute/replication_seed/tests/quarantine_reads_tests.rs
  crates/engine/shamir-db/src/shamir_db/execute/replication_seed/tests/validation.rs
  crates/engine/shamir-db/src/shamir_db/shamir_db/seed/tests/catalogue_tests.rs
  crates/engine/shamir-db/src/shamir_db/shamir_db/seed/tests/gate_tests.rs
  crates/server/shamir-server/shell/connect/profile.rs
  crates/server/shamir-server/shell/output.rs
  crates/server/shamir-server/shell/parser/session.rs
  crates/server/shamir-server/shell/terminal/secret.rs
  crates/server/shamir-server/src/boot/config/tests/backup_schedule_tests.rs
  crates/server/shamir-server/src/boot/policy/mod.rs
  crates/server/shamir-server/src/engine/server/server_launcher/support/helpers.rs
  crates/server/shamir-server/src/engine/server/server_launcher/tests/shutdown/shutdown_store_release_tests.rs
  crates/server/shamir-server/src/lib.rs
  crates/server/shamir-server/src/main.rs
  crates/server/shamir-server/src/tests/durability/restore_tests.rs
  crates/server/shamir-server/tests/admin/shell/access_activity/holders/child_signature_leaks.rs
  crates/server/shamir-server/tests/admin/shell/core/harness.rs
  crates/server/shamir-server/tests/admin/shell/core/transport.rs
  crates/server/shamir-server/tests/admin/shell/secure/secure_fixture.rs
  crates/server/shamir-server/tests/common/mod.rs
  crates/server/shamir-server/tests/e2e/transport/ipc_e2e.rs
  crates/server/shamir-server/tests/e2e/transport/ipc_resume_e2e.rs
  crates/server/shamir-sync/src/sync/replication_seed/install/subscription/tests/disk_tests.rs
  crates/server/shamir-sync/src/sync/replication_seed/install/tests/disk_tests.rs
  crates/server/shamir-sync/src/sync/replication_seed/install/tests/frame_corruption_tests.rs
  crates/server/shamir-sync/src/sync/replication_seed/tests/bounds_tests.rs
  crates/server/shamir-sync/src/sync/replication_seed/tests/disk_export_tests.rs
  crates/server/shamir-sync/src/sync/replication/transport/seed/terminal.rs
Report: a table file -> verdict -> the fixes.
RULES FOR THIS LANE: you cannot run anything (no cargo, rustc, tsc, vitest): read every changed file back and trace types, imports and visibility by hand against the CURRENT definitions; the orchestrator runs fmt, clippy -D warnings --all-targets and layout on the touched crates after you report. Write each fix to disk as soon as you decide it; no delegated workers or reviewers; work about 90 minutes at most and report even if partial with a DONE / NOT DONE table. Never weaken an assertion; never delete a test whose subject still exists. OWNER DECISION (binding): backward compatibility may be broken freely; the Rust numeric codec and DTOs under crates/query/shamir-query-types are AUTHORITATIVE. Layout limits: at most 7 entries per folder, at most 1000 lines per source file (new logic goes into a new file).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane `cargo` itself is blocked; the ONLY compile access is the command `lanegate <crate> [<crate> ...]` (fmt + clippy -D warnings --all-targets + layout for the crates you touched, serialized through the machine-wide queue; it may wait in the queue and run 10-40 minutes: run it in the foreground and wait for it, do not start cargo any other way). When your edits are complete run `lanegate` once, fix EVERY error it prints, run it again until it prints fmt_rc=0, clippy_rc=0 and layout_rc=0 (a failing layout check on a folder you did not touch is pre-existing: say so), and only then write the final report. Never run any test, build, tsc or vitest. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
