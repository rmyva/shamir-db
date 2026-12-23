# 464 - SW4 oracle gaps: prove the remaining oracles of brief 460 with deterministic tests (task #2260, under #2028 #2029)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `sw4-oracles-2210`, based on `batch-n-2210` (the third wire batch, not yet landed; it contains the lane-4 grant producer, its gate-green fixes and the cohort selector). The orchestrator gates, commits and pushes. Nothing may be built or tested. TESTS ONLY: no production file is edited; a production defect you find is reported with exact file and line, never fixed here.

## What and why

Lane 4 (brief 460, report `docs/dev-artifacts/reports/2026-12-13-sub-push.md`, section 5, lane 4, the last "CI:" paragraph) required these oracles: real Execute with two aliases and one per-alias cap refusal; whole-request denial before and after; filtered and `when=false` subscribe; nested and TxBatch marker only; unknown unsubscribe including an id above `i64::MAX`; the actual ack at the size limit and at limit+1; encode failure and zero leaked slots; exact stashed and emitted body; independent mixed write outcome; the named request path byte-identical to today. The lane-4 executor reported most of them, but three are not confirmed:

1. **The ack at exactly the limit and at limit+1 byte.** The executor could not make it deterministic through a full request because the reply carries `execution_time_us` (its msgpack width varies), so the tests only check "fits unbounded" and "refused at a 16 byte cap". Do it deterministically one level lower: `finalize_reply` in `crates/server/shamir-server/src/engine/db_handler/handlers/subscribe_handler.rs` takes the cap (`size_cap`) as an explicit argument and `encode_activation_reply`/`project_reply_bytes` encode a `BatchResponse` you build with a FIXED `execution_time_us`. Build the response and the activation as the existing tests do, measure the exact projected length L once with the same functions the production path uses, then assert: cap L accepts (returns `None`, the bytes are stashed or handed off, the gate is released, the slot stays registered) and cap L-1 refuses with `result_too_large` (every reservation of the request removed, nothing handed off, no Event or Closed emitted). Never hand-type L: compute it.
2. **Whole-request denial before and after activation.** Find how the all-source authorization/denial precedence is exercised today (grep `subscribe_handler_tests.rs` and the neighbours for denial) and prove both orders: a denied source in the same request before a granted subscribe and after it; the whole request is denied, no bridge is spawned, zero slots remain, no grant leaves.
3. **Nested and TxBatch markers only.** A subscribe op nested inside a sub-batch or for-each, and a subscribe inside a `TxBatch`, is a marker and never a live handle: no bridge, no reservation, the existing nonactivation behavior (`activate_subscriptions` doc comment). Prove it with real batches built through the query builder.

Also produce, in your report, a table `oracle -> test name -> file` for EVERY oracle listed above, marking each as present (name the existing test), added by you, or impossible (say why).

## Hard constraints

- Layout: `tests/handlers/subscribe_handler_tests.rs` has 981 lines and its folder has 7 entries: do NOT add to it. `tests/receipts/` has 6 entries (room for ONE more entry) and `tests/receipts/subscription_ack_tests.rs` has 297 lines. Put new tests in new files; if more than one new file is needed make ONE new subfolder under `tests/receipts/` (for example `subscription_oracles/` with its own `mod.rs` that only re-exports/declares modules) and wire it into the `receipts/mod.rs` manifest. At most 1000 lines per file, at most 7 entries per folder (count untracked files yourself), one primary item per `.rs` file, `mod.rs` declares only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening beyond what the neighbouring tests already use (reuse the existing helpers `sub_db_with_cap`, `hex_bytes`, `subscribe_batch`, `admin_session`, `run_with_guard_slot`, `with_projected_reply_slot` where they fit).
- Queries and batches are built with `shamir-query-builder`; a raw byte literal is allowed only as an oracle. Never hand-type a count or a byte string you can compute from the same code path; clippy argument limit is 7.
- No dependency, version or manifest change.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files; throwaway standard-library Python. NO cargo of any kind. Nothing can be compiled here: grep every identifier you use across the crate and confirm definition, signature and visibility (trait imports, private module paths, `Option` vs `Result` in every `?`, `mut` on bindings that call `&mut self` methods such as `abort`/`release_ok`, unused imports and variables under `-D warnings`, `cfg(test)` gating, new files wired into their `mod.rs`).

## Report (at most twelve lines)

The oracle table described above; files and line counts; for each new test what exact mutation of production code would make it fail; defects found in production files (file:line, exact text); the `rustfmt` and `check_layout.py` exit codes; the crates to gate (expected `shamir-server`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
