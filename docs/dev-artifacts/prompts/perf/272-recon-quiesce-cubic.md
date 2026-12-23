# 272 - RECON for task #2141: why the quiesce step of the scaling harness is super-linear (report only)

Strategy: ONE read-only rush executor in its own worktree and branch `recon-2141d`, based on the branch `scale-envelope-1m` (it holds the harness `crates/engine/shamir-engine/benches/scale_envelope/`). Other lanes run in parallel in other worktrees. Write ONLY the report file named below; change no other file.

## Why

The scaling mode of the harness measured, per row count n, a phase `scaling_quiesce:<n>` (a clean shutdown of the table with a drain, followed by `gc_overlay_to`; read the harness file to see exactly which calls). With the direct non-transactional loader it took 14.5 s at 20,000 rows and 115.6 s at 40,000 rows: a ratio of 8 for 2x the rows (exponent about 3). The MVCC overlay-winner merge (quadratic in the overlay size, see task #2141; the fix is on the branch `overlay-merge-linear`, read it with `git show overlay-merge-linear:<path>` and `git diff scale-envelope-1m...overlay-merge-linear`) does not obviously explain a cubic term. The orchestrator wants the mechanism before 0.1.0 so that the limits document can say whether a restart, a shutdown or a backup of a large table can stall.

## Question

Find the algorithmic mechanism of the cubic-looking growth of the quiesce step. Read the whole call chain of the calls the harness makes there (the clean shutdown, the journal-writer wait, the drain and `gc_overlay_to`, the overlay garbage collection, the version-entry structures) and derive, for each loop and each data-structure operation on the path, its complexity in n (rows) and in m (overlay entries). Name the term that dominates, with file and line. Check three candidates explicitly and say for each: confirmed by the code, excluded by the code, or cannot be told from reading: (1) a per-entry scan of a container that grows with n (nested loops: an O(n) removal or lookup inside an O(n) loop inside an O(n) loop); (2) repeated full recomputation per drained batch (the drain re-walks the whole overlay for every version it retires); (3) the same quadratic merge being re-run once per call because the overlay is re-opened for every garbage-collected version. State whether `overlay-merge-linear` changes the quiesce complexity and why.

Separate what you READ (cite file and line) from what you INFER, label each. Propose the smallest surgical fix IN WORDS (no code edit) and the measurement that would confirm it (one harness phase or one CI dispatch of the existing workflow `perf-gate.yml` with `job=scale-envelope`, `scale_mode=scaling`, `scale_scaling_rows=20000,40000,80000`; the orchestrator runs it).

## Deliverable

ONE new file `docs/dev-artifacts/reports/2026-12-06-2141-quiesce-cubic.md`: the call chain with the complexity of each step, the dominating term, the three candidates with verdicts, the proposed fix and measurement, and what remains unknown. At most 250 lines.

## Out of scope, do NOT touch

Every other file, production code, the harness, tests, workflows, dependencies, versions. No build, no test, no cargo command is needed in this lane.

## Time bound

One run.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
