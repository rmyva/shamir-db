# Brief: CLIENT-PARITY TypeScript (task #2442)

The owner's rule of 22.12: every client offers every capability of the server. Start with your own table: each `DbRequest`, each `BatchOp`, each option and limit of the server against this client (`docs/guide-docs/guide/client-matrix.md` is the public form of it), and close what is missing. The list below comes from an audit of the morning of 22.12; other lanes have closed parts of it since, so check each point first. `client-matrix.md` and the page of this client are true when you finish. Tests for each capability; live tests against a real server where the client has a live suite, written now and run by CI.

## Goal

1. Builders and calls that are missing: CancelRequest, CancelTx, CancelCursorAdmin, ListShapeStats, ResetShapeStats, StartBackup, BackupStatus, CancelBackup, StartExport, ExportStatus, CancelExport; replication DDL and `repl`, operator status, get record.
2. `limits` drops `max_total_queries`, `max_total_work`, `max_page_size` and `max_offset` (`builders/write/batch.ts`).
3. Operations that need an HMAC tag (drop function, drop validator, replace, definer, secrets) cannot be signed by a caller, because `canonicalBatchOp` is not exported: the client signs them itself, as the Rust client does, and the function is public for special cases.
4. Rotation and KDF hints of the login are visible. Errors of the envelope and session are typed. A write whose reply was lost is an unknown outcome and never marked retryable.
5. Page size for each cursor fetch; cancellation of a pending call by `AbortSignal`; `tx_handle` and `asOfVersion` accept 64-bit values without loss.
6. The insert builder `onConflictSelect` was written on the fork branch `feat-onconflict-ts-2197` (commit `442d6f015`, readable with `git show`) for the old named wire and never landed: carry it over with its tests.
7. `client.ts` is at the line limit: split it along its seams first.

## Not yours

REST sessions (#2431), the browser live test (#2270), the server and the Rust, Node and shell clients, `.github/**`. New fault codes from 85 on arrive from #2454.

Work from facts: read the code before you change it, and say so when a statement in this brief is wrong. Every client (Rust, TypeScript, Node, shell) gets a new capability in the same change; the wire dictionary, the shared vectors, the generated tables, the protocol pages and the guide follow. Every behaviour change has a test that fails without it; a server behaviour has a test over a real server in `crates/devtools/shamir-e2e`.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, npm/tsc/vitest builds and runs, WASM builds, e2e and integration harnesses, and any other command whose purpose is to build the project or run its tests. ALLOWED locally, scoped to the touched crates (plus dependents when a public signature changed): `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>`, `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. If you believe a build or a test run is needed, say so in the final message.

Every cargo command goes through the machine-wide lock and the CPU cap given in the launch message, with `-j 3` (before the `--` of clippy) and `RUSTC_WRAPPER=` empty. Write its output to a log file OUTSIDE the repository and read the file; never pipe cargo output. A command that can take longer than ten minutes is started with the tool's `run_in_background: true` and you wait for its notification: never a bare `&`, never `sleep` polling. Never kill a process you did not start.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git (`status`, `diff`, `log`, `show`, `grep`) is allowed. Do not push, do not open pull requests, do not start sub-agents.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files left in the tree. No test is deleted, ignored or weakened to make a gate pass; a test whose subject no longer exists is removed and listed in the report with the reason.

For this lane: `cargo fmt` for the touched crates and the layout gate; do NOT run clippy or check, the orchestrator compiles the branch. In `crates/client/shamir-client-ts` you may run `npm ci` once, `npm run typecheck` and single vitest files, under the CPU cap of the launch message.

Report: one standalone message in English: what changed (file and line), the tests and why they fail without the change, wire changes, the commands you ran with their real results, what is not done, open doubts.
