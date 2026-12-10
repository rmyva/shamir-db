# 428 - a real Pull head: no fallback, whole-page head bound on the follower (#2213)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `oq3-pull-head-2210`, based on `fuzz-tail-2210` (master plus the first fuzz-tail round, the pull request under CI) plus the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

A research lane settled this question with ONE decision and the exact lane scope: read `docs/dev-artifacts/reports/2026-12-10-open-questions.md` in your worktree for the section named below (and its evidence lines) before you start. The section is quoted here for convenience; the report file is the authority for citations.

## 3. #2213 — Enforce a real Pull head before 0.1.0

**Reason.** Both producers substitute the requested `from_version` on a failed head read. That can be below a legitimate backfill page, so a follower-only fix would reject good data. Conversely the existing follower test expects a bookmark *above* the reported head. Fix both ends together. The bound checks consistency within a reply; it does not authenticate a dishonest leader's claimed history.

**Execution lane and evidence:**

1. In `crates/server/shamir-server/src/engine/db_handler/handlers/repl_handler.rs:506–525` and `crates/server/shamir-sync/src/sync/replication/transport/in_process.rs:329–350`, remove **both** `unwrap_or(from_version)` fallbacks. After the final page selection/long poll, read `instance.current_commit_version().await?` alongside identity/gap metadata on that same repo instance. On failure use the existing `ReplResponse::Error` with `replication_read_error` and no page (wrapped in `Ok` for the in-process source). Never clamp to the page or substitute the request position. This is the latest-state upper bound, not a contiguous replay/seed position (`crates/engine/shamir-engine/src/repo/instance/repo_instance/transactions.rs:25–43`).
2. In `crates/server/shamir-sync/src/sync/replication/follower_loop/loop_body.rs:574–603,621–623,733–747`, keep identity, epoch, gap and strict-decode precedence. Inspect **every** decoded event before entering apply. On the first `event.commit_version > current_version`, return a new typed terminal `ReplError::EventAboveHead { event_version, current_version }` from `crates/server/shamir-sync/src/sync/replication/error.rs`. No prefix apply, receipt, bookmark write, acknowledgement or progress credit. Equality is legal; do not require contiguity or turn an empty page into an error. In `crates/server/shamir-sync/src/sync/replication/supervisor/start.rs:540–569` use the existing generation-fenced `resync_required` persistence with the real reason, not invented journal-gap bounds.
3. **CI:** invert `crates/server/shamir-sync/src/sync/replication/follower_loop/tests/hostile_input/pull_body_tests.rs:363–403`. An over-head event, including one *after* a good first event, yields the exact variant/versions, untouched rows/receipt/bookmark and a stopped subscription. A page ending exactly at head applies; a historical page below head and an empty poll retain their behavior. Exercise failed post-page head reads through both `crates/server/shamir-server/src/engine/db_handler/tests/handlers/repl_handler_tests.rs` and `crates/server/shamir-sync/src/sync/replication/tests/pull/pull_bounds_tests.rs`: observe `Error`, never `Pull`. Update the Pull contract in `docs/dev-artifacts/roadmap/REPLICATION.md:422–428`.

**Do not touch:** wire DTO/layout, epoch numbering, WAL/receipt/bookmark format, long-poll timing, engine apply ordering or gap semantics. A temporary inability to read the producer head is an error *reply* and remains retryable; it is not the terminal inconsistent-page case.

## Hard constraints

- No dependency or version change (no crate, npm package, action, tool or image pin); no tag or release; no wire-ID, handshake, codec-negotiation or on-disk-layout change beyond what the decision names. Where the work seems to need one, say so in the report and stop that part.
- Each oracle you write must fail when the behavior it pins is broken; a test that cannot fail is not delivered. Tests go in `tests/` folders per CLAUDE.md; no inline `#[cfg(test)] mod`.
- Where a test that already exists pins the OLD behavior (a characterization written earlier), turn it into the new oracle and say so; never delete a case or weaken an assertion silently.
- A test binary holds one `#[global_allocator]`: never add a second one.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates for the crates you name), no npm, no test run. Re-read every changed file at the end for imports, privacy, unused items and module paths, because CI cannot show them early.

## Report (at most fifteen lines)

What changed (files, line counts); each CI oracle and what breaks it; deviations from the decision with evidence; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-server shamir-sync.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
