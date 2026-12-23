# 427 - one request depth cap of 256 on every database-body entrance (#2212)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `oq1-depth-cap-2210`, based on `fuzz-tail-2210` (master plus the first fuzz-tail round, the pull request under CI) plus the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

A research lane settled this question with ONE decision and the exact lane scope: read `docs/dev-artifacts/reports/2026-12-10-open-questions.md` in your worktree for the section named below (and its evidence lines) before you start. The section is quoted here for convenience; the report file is the authority for citations.

## 1. #2212 — One physical request cap: 256

**Reason.** A request does not gain stack budget by arriving over a different transport. The estimate behind 448 was not a measurement; the checkpoint records a Windows 2 MiB stack overflow on the named REST path at that depth. Raising the working shared limit would reopen that failure. Lowering the other entrances is an intentional pre-release restriction, not a claim that arbitrary Rust deserializers are safe at 256.

**Evidence.** `crates/net/shamir-connect/src/common/primitives/msgpack_extent.rs:69–85` explains 448 and exposes a parameterized iterative gate. `crates/query/shamir-query-types/src/wire/preflight/raw_cursor.rs:28,398,418` owns 256; `crates/query/shamir-query-types/src/wire/preflight/request_decode.rs:103–129` walks **both** codecs. The mismatch is specifically the named native and token-WS branches; their numeric branches use the shared decoder. See the three production files below and `docs/checkpoints/now-2026-12-09-202712.md:22`.

**Execution lane.** Keep the sole application policy constant `MAX_RAW_WIRE_DEPTH` in `raw_cursor.rs`. Pass it to the depth-only gate and, where used, `scan_depth_bounded` for full extent; use the same value in error text and boundary fixtures. Do not import query types into `shamir-connect`: the latter supplies a *scanner*, not the database protocol policy. Its generic default must not govern any database-body entrance. The limit counts containers from the inner body root (scalar = 0, root map/array = 1); it is separate from transport byte quotas and filter/batch semantic depth.

- Native: `crates/server/shamir-server/src/engine/db_handler/repo_admin/native_handler.rs:37–48,64–93`. REST: `crates/server/shamir-server-security/src/security/perimeter/http_rest/executor.rs:35,241–249,339–361`. Token WS: `crates/server/shamir-sync/src/sync/connection/token_ws/token_loop.rs:349–392`. Keep classification, depth-before-recursion, existing error envelopes and alias/trailing-byte error precedence. Correct the obsolete named-path account in `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md:213,245–253`.
- **CI:** extend `crates/query/shamir-query-types/tests/strict_body_tests.rs:69–94`, `crates/server/shamir-server/src/tests/engine/hostile_input/entry_dispatch/dispatch_fuzz_tests.rs:441,566`, `crates/server/shamir-server-security/src/security/perimeter/http_rest/tests/entry_fuzz/executor_fuzz_tests.rs:634–663,708` and `crates/server/shamir-sync/src/sync/connection/token_ws/tests/token_loop_hostile_tests/depth_cap_tests.rs:59–90`. Measure encoded depth, not the number of wrappers added. For each codec and entrance: valid 256 reaches the handler once; 257 gets the early typed depth refusal and zero dispatches; a subsequent shallow request works. Retain Windows on the nominal stack, malformed/trailing controls and representative builder requests.
- **Do not touch:** Cargo manifests/locks, serde defaults, handshake or replication framing, thread-stack settings, semantic query limits, wire IDs or codec negotiation.

## Hard constraints

- No dependency or version change (no crate, npm package, action, tool or image pin); no tag or release; no wire-ID, handshake, codec-negotiation or on-disk-layout change beyond what the decision names. Where the work seems to need one, say so in the report and stop that part.
- Each oracle you write must fail when the behavior it pins is broken; a test that cannot fail is not delivered. Tests go in `tests/` folders per CLAUDE.md; no inline `#[cfg(test)] mod`.
- Where a test that already exists pins the OLD behavior (a characterization written earlier), turn it into the new oracle and say so; never delete a case or weaken an assertion silently.
- A test binary holds one `#[global_allocator]`: never add a second one.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates for the crates you name), no npm, no test run. Re-read every changed file at the end for imports, privacy, unused items and module paths, because CI cannot show them early.

## Report (at most fifteen lines)

What changed (files, line counts); each CI oracle and what breaks it; deviations from the decision with evidence; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-query-types shamir-server shamir-server-security shamir-sync.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
