# 448 - flake: `tls_load_hostile_tests::every_proper_cert_prefix_refuses_typed` fails on Windows with a 2-second watchdog timeout (new task, tracker id assigned by the orchestrator)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `flake-win-tls-2210`, based on upstream master. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## Evidence (CI ground truth, upstream PR 699 run, `cargo test integration (windows-latest)`; the PR does not touch this test or the code it exercises, so this is a failure without a code change)

```
FAIL [   8.271s] (1488/1520) shamir-server-security::tls_load_hostile_tests every_proper_cert_prefix_refuses_typed
thread 'every_proper_cert_prefix_refuses_typed' panicked at crates\server\shamir-server-security\tests\tls_load_hostile_tests.rs:169:49:
case prefix-326 did not terminate within 2s; input hex[:128]=2d2d2d2d2d424547494e2043455254494649434154452d2d2d2d2d0d0a4d49494251...
thread 'tls-load-case-prefix-326' panicked at crates\server\shamir-server-security\tests\tls_load_hostile_tests.rs:210:18:
prefix-326: control reload not stable: Err(Mismatched { cert_exists: false, key_exists: true })
```

Observed: the whole test took 8.27 s for several hundred prefix cases (about 25 ms each on average), and exactly one case (prefix-326, a prefix of the PEM certificate of about 326 bytes) exceeded the 2-second watchdog of `run_case` (lines ~149-173). The second panic comes from the WORKER thread of that case, which is still running after the test thread panicked: `expect_control_reload` (line ~208) found `cert.pem` missing (`cert_exists: false`). Inferred (verify by reading): the test thread panicked and unwound, the `TempDir` of the test was dropped and deleted the directory while the worker was still inside its case, so the second panic is a teardown artifact that hides the real question: why did ONE case take more than 2 s while the others take milliseconds.

## Work

1. Find the mechanism by reading, not guessing: what `run_case` really measures (thread spawn with a 32 MiB stack, `fs::write` of the hostile cert, `load_or_generate` with its file reads and PEM parse, the snapshot reads, the control reload and its `fs::write`), which of those can stall on Windows under nextest parallelism (about 1500 tests in one run, antivirus or indexer scanning a freshly written file, a stack-commit or thread-creation stall, a lock held by another process on a path that is rewritten), and whether the SUT itself (`load_or_generate` in `crates/server/shamir-server-security`) can legitimately take seconds for some prefix (for example a path that regenerates a key pair). Name the exact line and the sequence; mark clearly what is observed (the log above) and what is inferred.
2. Fix the CAUSE at the narrowest layer that owns it. The watchdog exists to catch a hostile input that makes the parser loop forever; an I/O stall of a few seconds on a loaded runner is not that. A fix may separate the two (for example run the file writes outside the watched section, or give the watched section a budget that still catches an infinite loop but tolerates a stall, with the reasoning written next to the constant), but never weaken an assertion, never remove the typed-refusal, snapshot or control checks, and never swallow the timeout. Whatever you choose, the misleading teardown race must go: a timed-out case must not let the `TempDir` be deleted under a running worker (keep the directory alive until the worker is joined or detach it deliberately and say so), so that the next failure reports one panic with the real cause.
3. Register the flake and add failure-only diagnostics per the repository rule ("Every flaky test carries failure-only diagnostics" in `CLAUDE.md`): add an entry to `docs/dev-artifacts/design/flake-failure-logs.md` (read its format first) and instrument this test file with `shamir-test-diag`'s `FlakeGuard` (check that `shamir-server-security` already has it as a dev-dependency; if not, say so in the report and do NOT change a manifest): per-case timeline marks that carry the case name and the elapsed time of each phase (spawn, write, load, snapshot, control), a bounded note of the slowest case seen so far, printed only on failure. Marks state only what code has already done; no secrets (the inputs are public test certificates, but print only lengths and names, not key material).
4. Check the sibling tests of the file (`every_proper_*`, the mutation and key tests) for the same watchdog and the same teardown race and fix the class once.

## Hard constraints

No dependency or version change (no crate, npm package, action, tool or image pin), no tag or release. No machine path in any file you write. At most 1000 lines per source file, at most 7 entries per folder (count yourself, untracked included). One primary item per `.rs` file, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run, no git mutation. Re-read every changed file at the end for imports, privacy, unused items, module paths and `cfg(test)` gating.

## Report (at most fifteen lines)

The root cause (observed vs inferred, exact lines, why intermittent and why only Windows); what changed (files, line counts); the flake registry entry; what breaks if the fix is reverted; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-server-security.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
