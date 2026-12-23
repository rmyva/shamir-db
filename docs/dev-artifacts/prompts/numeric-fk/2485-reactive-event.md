# Brief 2485: a reactive delivery sees its event again

Task #2485. Agent type: `sm`. Worktree: `reactive-event-2485`, branch of the same name, cut from `landing-5`.

A subscription that delivers a `batch` or a `call` used to give it the event: `$event.table`, `$event.op`, `$event.key`, `$event.commit_version` (`SUBSCRIPTIONS.md`, section on `DeliverMode`; the code before the change: `git show 282c6e1d3^:crates/server/shamir-server/src/engine/subscriptions/flow/reactive.rs`). The move to numeric field ids (`282c6e1d3`) lost it: `execute_reactive_batch` and `execute_reactive_call` ignore the change and the version, and the wire value made for it, `FilterValue::Reactive { field }`, resolves to nothing (`evaluation/semantics/resolve.rs`).

Goal: `FilterValue::Reactive` has the value of the event that caused the delivery, everywhere a value is resolved inside the delivered batch or call: filters, written values, `bind`, loop lists, call parameters, `when`, nested sub-batches and loops. Outside a delivery it is refused at batch entry with a typed error. No new wire form if the existing one carries what the document promises; the form of the key and of `op` follows the document, or the document is corrected if the old code did otherwise. The event must not leak from one delivery into another, and caches keyed by a filter or a condition must not reuse a value of another event.

Clients: every client (Rust builder, TypeScript, Node, shell where a person writes such a request) can write it, by one plain helper each, and `client-matrix.md` says so. Check what the builders offer today before adding.

Tests: engine and server tests for each of the four values and each place; one live test per client that has a live lane, next to its subscription tests (written, not run). Documentation: `SUBSCRIPTIONS.md`, the guide on subscriptions, `CHANGELOG.md` (a regression repaired). Look for other things that `282c6e1d3` accepted on the wire and no longer does: parameters with a leading underscore and values that resolve to nothing in the subscription code. Repair what is of the same kind and small, report the rest.

## Compile / build / test policy - MANDATORY, highest priority

Compilation, builds and tests run on GitHub CI, not on this machine. BANNED: `cargo check`, `cargo clippy`, `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, WASM builds, e2e and integration harnesses. ALLOWED: `cargo fmt -p <crate>` and its `-- --check`, `python -I scripts/ci/check_layout.py`, `tsc` and `vitest` without a server under `capc 80` in `crates/client/shamir-client-ts` (link `node_modules` from `worktrees/numeric-fk-int-2210`, then remove the link; install nothing). Because nothing compiles Rust here, re-read every file you edit for imports, signatures and visibility. If you believe a build or a test run is needed, say so in the report.

NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `merge` / `commit` / `push`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits. Read-only git is allowed. Do not start sub-agents. Never kill a process you did not start.

Repository rules (`CLAUDE.md`) bind you: at most 7 entries per folder and 1000 lines per source file, `mod.rs` only re-exports, tests in `tests/` directories, imports at the top, no `#[allow]` added, terse comments, no private machine path in any file, no scratch files in the tree, no new dependency or version change, queries built only through the query builders. No test is deleted, ignored or weakened to make a gate pass.

Report: one standalone message in English: design decisions, changes with file and line, tests and why they fail without the change, what you could not verify, open questions.

Findings below come from reading code. Prove each with a test that fails today before you fix it; if one is wrong, say so and leave the code alone. The change covers every client (Rust, TypeScript, Node, shell) and the documentation wherever a user can see it. Then look for the same mistake nearby.

