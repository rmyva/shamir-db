# 468 - Live compatibility matrix, Rust socket legs with the numeric cohort OFF (task #2265, under #2028 #2029)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `lm1-rust-off-2210`, based on `batch-n-2210` (the third wire batch, not yet landed; it contains the numeric subscription path with emission OFF by default, the Rust client mux and the research report below). The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-live-matrix.md` (research 463; the path keys `M`, `E`, `A`, `R`, `T` and the others are expanded at its top). Your lane is **lane 1, the OFF part** of its section 6; section 2 ("what OFF proves") is your oracle list, section 3's capture protocol is the method. The default-off behavior is itself a release claim: with the cohort OFF nothing a deployed peer can observe changes. This lane does NOT turn anything on and does NOT need the fixture server of lane 2 (ON legs are a later lane).

Write set (one writer per path): `crates/devtools/shamir-e2e/tests/matrix/numeric/{mod.rs,subscription.rs,native_wire.rs}`, `.../matrix/token/{ws.rs,ws/subscription.rs}`, the REST denial cases beside `raw_rest_post` in `.../matrix/token/http/numeric.rs`, and matrix-only capture support under the NEW subscription module. No server, client, query-types, TypeScript or workflow edits. The shared manifest `M/numeric/mod.rs` gets only your module lines (it is also a shared previous HTTP-lane file: append, do not reorder). Check every folder's entry count (at most 7, untracked included) and the 1000-line file limit; one primary item per file; `mod.rs` declares only.

Deliver the section-2 table as live tests against the real stock server launched the way the existing matrix tests launch it (`M/common.rs`, `M/token/common.rs`):
1. Named Subscribe, a matching mutation, snapshot/Ready ordering and Unsubscribe through the existing named reader: pin the exact request body and the stable legacy grant/outer/inner byte slices against independent legacy encodings; take ids, seq, plan and time from the capture, never freeze live clocks. A lookalike alias stays ordinary data.
2. A Numeric request to the default (OFF) server: numeric DB root 3 with a legacy flat string-keyed grant at the requested alias (NOT a typed tag 9), unsubscribe likewise legacy inside numeric, outer and inner frames Named. Capture a named subscription on the same connection alongside. Record that the strict Rust reader refuses the legacy grant (decision of the program: refuse rather than negotiate) without registering a handle or retrying, and close the connection to release the stream already created server-side.
3. REST: valid authorized named and numeric POSTs of a Subscribe and of an Unsubscribe are refused with HTTP 400 and the DB error `not_supported_over_rest` in the request codec, no grant, no side effect of a mixed write, and a following permitted read works.
4. Mixed Named/Numeric requests interleaved on one connection and on two connections of the same server do not change each other's immutable profile (a Ping after a subscribe must not reset it).
5. Extend the test socket so it can send and receive independently (today `request()` assumes the next frame is its ack); do not expose private helpers across production crates; preserve the existing raw Ping tests untouched.

## Hard constraints

- Queries are built with `shamir-query-builder`; a raw byte literal is allowed only as an oracle, and expected bytes come from the shared vectors/wire oracles or from an independent legacy encoder in the test, never hand-counted. Never use weak substring/timeout-only assertions; never replay a write; no sleeps as synchronization (use readiness events/notifications with bounded timeouts).
- No dependency, version or manifest edit; clippy limit 7 function arguments; unused items fail `-D warnings`; `Option` vs `Result` in every `?`; trait imports; private module paths (crate-root re-exports only).
- Allowed local checks only: `python -I scripts/ci/check_layout.py`, `rustfmt --edition 2021 <file>`, reading, throwaway standard-library Python. NO cargo.

## Report (at most fifteen lines)

Files and line counts; for each leg of the list above: the test name, what it observes on the wire, and the counterexample it catches; what is NOT done and why (historic-peer driver, ON legs); the `rustfmt` and `check_layout.py` exit codes; CI target (`shamir-e2e:matrix`) and the crates to gate (expected `shamir-e2e`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
