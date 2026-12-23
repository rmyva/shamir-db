# 366 - bodyless HTTP codec selector and classified denials (task #2063, decisions O5 and O6)

Strategy: one rush executor, own worktree and branch `wire-http-2210`, based on `wire-integ-2210`. The orchestrator gates, commits and pushes. Nothing may be built, tested or run.

## Why

Decision O6 (`docs/dev-artifacts/design/wire-dict-2-reply-boundary.md` lines 142-153, `wire-dict-2-reply-boundary-review.md`, spec `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md` lines 263-299): the codec of a reply to a request WITHOUT a body (synthetic GET `/ping`, eligible pre-body DB refusals) is chosen by the request-local header `X-Shamir-Body-Codec`; absent means named during rollout; complete POST bytes always win, including at revalidation; an eligible invalid or duplicate selector gives a status-only 400; the synthetic Ping's own bytes never decide its reply codec; WebSocket upgrades are not changed incidentally. The parser already exists in `shamir-query-types` (`wire/preflight/reply_encode.rs`) and in the Rust client (`client/session/token/options.rs`, `transport/token/http_conn.rs`) but the server service does not use it. Decision O5: classified inner errors are MIRRORED in the request's codec; unclassifiable-root native errors stay inner/named; malformed token-WS replies stay outer; the named WS-upgrade refusal stays during rollout; a final REST encoding failure is HTTP 500 with NO DB body, and must not turn ordinary application errors into 500 (the scoped handler collapses handler errors, so do not map every `ApplicationError` to 500).

## What to deliver

1. Carry the selector as request-local metadata through the transport (`crates/net/shamir-transport-http/src/{config.rs,gate.rs,server/service.rs}` and their callers and mocks), the server mapping (`crates/server/shamir-server/src/boot/config/http_mapping.rs`), the launcher (`crates/server/shamir-server/src/engine/server/server_launcher/http/launcher.rs`) and the REST executor (`crates/server/shamir-server-security/src/security/perimeter/http_rest/executor.rs`). Keep the transport generic: it forwards metadata, the application callback applies the shared parser and encoder.
2. Replace the hard-coded Named post-decode arms in `executor.rs` (lines near 104-145, 218-232, 257-314) with the codec of the request, and the named inner policy denial in `crates/server/shamir-sync/src/sync/connection/token_ws/token_loop.rs` (lines near 393-422) with the mirrored classified error, per O5 above.
3. Tests (separate files): raw HTTP status/body matrix: numeric and named Pong BYTES, absent/invalid/duplicate selector, early versus late 403 precedence, contradictory POST header (POST bytes win), unchanged WS-upgrade refusal, status-only encode failure, no malformed fallback, no retry under the other codec.
4. Compose with master's #2149 dispatch hardening and #2203 depth gates (`named_body_is_one_value`, `decode_request_gated`): do not weaken or move them; do not edit shared decoder internals (`wire/preflight`, `wire/codec`).
5. NOT in scope: any dependency or version, new crate, `#[allow]`, visibility widening, TS code.
6. Layout: at most 1000 lines per file (`core.rs` of the handler is near the limit: do not touch it), at most 7 direct entries per folder (count untracked files; the REST `tests` folder is already at 7).

## Acceptance (observable in CI)

`cargo clippy --all-targets -D warnings` and `cargo fmt --check` clean for `shamir-transport-http`, `shamir-server`, `shamir-server-security`, `shamir-sync`; their lib and integration tests pass on Linux and Windows; layout and rust-guard pass; no test lost or weakened.

## Report (at most twelve lines)

Per file what changed, how the selector reaches the executor, which arms still encode Named and why, line and entry counts, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
