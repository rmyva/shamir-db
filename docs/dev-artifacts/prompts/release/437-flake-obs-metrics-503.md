# 437 - flake: `observability_http::endpoints_return_expected_codes_and_content` got 503 from `/metrics` (new task, tracker id assigned by the orchestrator)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `flake-obs-503-2210`, based on upstream master. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## Evidence (CI ground truth, upstream PR run, `cargo test integration (ubuntu-latest)`; the PR does not touch this code, so this is a failure without a code change)

```
FAIL [ 1.293s] (645/736) shamir-server::misc observability_http::endpoints_return_expected_codes_and_content
panicked at crates/server/shamir-server/tests/misc/audit_log/observability_http.rs:189:5:
assertion `left == right` failed: metrics status
  left: 503
 right: 200
```

In the same test `/healthz` returned 200 and `/readyz` returned 200 one step earlier (lines ~173-181), then `/metrics` returned 503.

What the code says about the 503 of `/metrics` (`crates/server/shamir-server-security/src/security/observability/mod.rs`, `metrics_handler`, around lines 700-775): it has exactly two ways to answer 503: (a) `AppState.prom` is `None` (body `metrics recorder not installed`; the field doc says `None` when `install_recorder = false` AND no prior install happened), (b) the server's own shutdown token was already cancelled while the database sample ran (body `not ready`). The test reaches the server through the real launcher (`ServerLauncher::launch`, test file lines 71-106, retrying only on a bind error).

## Work

1. Find the mechanism by reading, not guessing: how the launcher decides `install_recorder`, how the global metrics recorder is installed and what happens when installation fails or was already done in the process (a swallowed error that leaves `prom = None`), whether anything in a test process can install a recorder first or cancel the shutdown token early, and why that could be intermittent (nextest runs each test in its own process: consider races between parallel processes on the picked port, a late bind, background tasks, the order of `set_ready` and recorder installation). Name the exact line and the exact sequence in the report; mark clearly what is observed (the log above) and what is inferred.
2. Fix the CAUSE at the narrowest layer that owns it (production if the handler or the installation path is wrong, the test if it races its own fixture). A retry loop, a sleep or a swallowed status is NOT a fix; never weaken an assertion.
3. Register the flake and add failure-only diagnostics per the repository rule ("Every flaky test carries failure-only diagnostics" in `CLAUDE.md`): add an entry to `docs/dev-artifacts/design/flake-failure-logs.md` (read its format first) and instrument this test and its siblings in the same file with `shamir-test-diag`'s `FlakeGuard` (check that `shamir-server` already has it as a dev-dependency; if not, say so in the report and do NOT change a manifest): timeline marks per request and a state note carrying the status AND the first 200 bytes of the body of any non-200 answer (so the next failure names which of the two 503 branches fired). Marks state only what code already did; no secrets.
4. Check the sibling tests of the file for the same race and fix the class once.

## Hard constraints

No dependency or version change (no crate, npm package, action, tool or image pin), no tag or release. No machine path in any file you write. At most 1000 lines per source file, at most 7 entries per folder.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run, no git mutation. Re-read every changed file at the end for imports, privacy, unused items, module paths and `cfg(test)` gating.

## Report (at most fifteen lines)

The root cause (observed vs inferred, exact lines, why intermittent); what changed (files, line counts); the flake registry entry; what breaks if the fix is reverted; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-server, shamir-server-security.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
