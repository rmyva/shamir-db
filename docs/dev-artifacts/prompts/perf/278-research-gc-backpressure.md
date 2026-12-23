# 278 - RESEARCH for task #2141: why the MVCC overlay garbage collection is cubic, and why the overlay is not bounded under fast ingest (report only)

Strategy: ONE read-only research session `research-2141e-1` (role `research`) in its own worktree and branch `research-2141e`, based on the branch `overlay-merge-linear` (it holds the order-preserving overlay-winner merge). Other lanes run in parallel in other worktrees (fuzz tests, a TypeScript codec round, an orchestrator diagnostic test on the branch `overlay-gc-diag` that measures the same GC). Write ONLY the report file named below; change no other file.

## Why this is hard and why it matters

The scale-envelope measurements of 2026-12-06 (CI runs on the fork) found that a normal client load through the production batch executor breaks at scale, and the cause is the overlay garbage collection, not what the first recon assumed.

MEASURED, `gc_overlay_to(durable_watermark)` on a table loaded by the direct non-transactional path (one version per row, `overlay_len` equal to the row count n, durable watermark equal to n, run in isolation after `shutdown_clean`, which itself takes only 7, 10 and 20 ms):
- n = 20,000: 19.2 s; n = 40,000: 155.1 s; n = 80,000: 1,727.9 s. Exponents 3.0 and then 3.5. After the call `overlay_len` is 0 and the data are correct: the time is pure CPU in the GC.

MEASURED, the production batch executor (the real client path: chunks of 1000 rows, one implicit Snapshot transaction per chunk, file WAL with Buffered commit tier, background drainer), loader `batch`:
- n = 1,000,000: load 19.4 s (51.7k rows/s). Immediately after the load `overlay_len` = 935,984, `durable_watermark` = 103 while `last_committed` = 1000 (so one version = one 1000-row chunk). The first full scan at that moment took 650 s (quadratic: the old merge; the new linear merge is on your base branch but the numbers above are from the old code). The drain that followed did not finish.
- n = 100,000: after load `overlay_len` = 35,480 (durable 70 of 100); the explicit drain then took 76 s for 30 versions replayed.
- n = 200,000: after load `overlay_len` = 135,772 (durable 73 of 200); the drain phase ran 5,032 s (84 minutes, beyond its 1800 s bound because the work is synchronous CPU that a timeout cannot interrupt) and ended with `overlay_len` 0.
- n = 50,000: `overlay_len` 1,000 after load (the drainer kept pace); the 20k and 40k smokes were the same, which is why the first recon concluded the real path was bounded. At 1M the drainer drained about 103 versions in 19 s (about 5.4k rows/s) while clients ingested 51.7k rows/s.

## Questions (answer both; separate what you READ with file and line from what you INFER, label each)

### Q1. The cubic term in the overlay GC

Read `crates/storage/shamir-tx/src/version/versioned_overlay.rs` (`insert`, `remove`, `remove_if_current`, `gc_upto`, `gc_candidates`, `snapshot_le`), `crates/storage/shamir-tx/src/mvcc_store/store.rs` (`gc_overlay_to`) and the drain call site `crates/engine/shamir-engine/src/tx/drain/drainer/drain_step.rs` (the overlay GC sweep near its end). The overlay keeps three structures per entry: a key-major `scc::TreeIndex<(RecordKey, u64), Arc<Entry>>`, a version-major `scc::TreeIndex<(u64, RecordKey), Arc<Entry>>` and an `scc::HashMap`. `gc_candidates` loops: open a guard, `by_version.range((Excluded(cursor), upper)).next()`, then `remove_if_current` (removes from all three), advance the cursor.

The scc crate version is 3.8.4; its source is in the local cargo registry of the machine (find the directory `scc-3.8.4` with a file search; it is outside the repository, read it, do not copy it). Read `tree_index.rs` (`remove_sync`, `remove_if_sync`, `remove_range_sync`, `range`, the `Range` iterator `next`) and `tree_index/` (`node.rs` `cleanup_root` and `cleanup_needed`, `leaf_node.rs`, `internal_node.rs`, `leaf.rs` `remove_unchecked` and the removed-slot handling).

Establish which operation is super-linear and why the total is about O(m^3) (per-entry cost about O(m^2)): candidates to confirm or exclude, each with the code that proves it: (a) a fresh `range(Excluded(cursor)..)` seek after the cursor key was just removed must skip an ever longer run of logically removed (not yet reclaimed) slots or empty leaves; (b) `remove_sync` triggers a tree cleanup (`cleanup_root`) that walks removed leaves on every call; (c) the epoch-based reclamation never advances during the loop (a long-lived `Guard` or per-iteration guards that do not let memory be reclaimed), so removed leaves accumulate; (d) key order versus version order: both trees are removed in version order, which is the insertion order of `by_version` but scattered in `tree` when keys are random; say how key shape (sequential or random 16-byte `RecordId`) changes the cost; (e) anything else you find. Give the complexity of each step in m, and say which measured number (19.2/155.1/1727.9 s) each model predicts.

Then propose the SMALLEST design that makes `gc_upto` O(k log m) or O(k) for k removed entries, preserving the semantics: only entries with `version <= threshold`; exact `(key, version)` removal guarded by `Arc::ptr_eq` against a concurrent `remove`; concurrent inserts of higher versions during the GC; idempotent duplicate inserts; the three structures and the atomic `count` and `byte_size` stay consistent; no `std::sync::Mutex` on the commit path (the repository bans it on hot paths). Compare at least: collecting a bounded chunk of candidates in ONE range pass and removing them afterwards; `TreeIndex::remove_range_sync` on the version-major tree plus per-entry cleanup of the other two; replacing the version-major tree by a structure that supports ordered bulk pop; draining by key-major order; rebuilding a fresh overlay when more than half the entries go (swap under the existing ArcSwap-style publication, if the type allows). For each: complexity, concurrency risk, size of the change, and what a 100k-entry guard test in `shamir-tx` should assert (a monotonic deadline, like the existing 300k merge guard in `crates/storage/shamir-tx/src/mvcc_store/tests/overlay_tests/overlay_merge_linear_tests.rs`).

### Q2. Why the overlay reaches 936k entries under fast ingest

Read the commit ack path and the backpressure: `crates/engine/shamir-engine/src/tx/commit/acknowledgement/tail.rs` (around lines 335-371: committers park on durable progress with a low and a high watermark and a wall-clock budget; after the deadline they proceed and the overlay bound is "relaxed"), the tunables that set the watermarks and the budget (find them in `crates/foundation/shamir-tunables`), the drainer loop and its wake rules (`tx/drain/drainer/`: `drain_step.rs`, `truncate.rs`, the 50 ms backstop), the batch executor's chunking, and the group-commit tier. Explain, with numbers, how `last_committed` can be 1000 while `durable_watermark` is 103 and the overlay holds 935,984 entries although the design says the overlay is bounded by the undrained window: (i) in what UNIT is the backpressure bound (versions, entries, bytes), and what row count is that bound for 1000-row chunks; (ii) was the backpressure abandoned in this run (deadline) and what in the code decides; (iii) how much of the drainer's slowness is the per-step `gc_overlay_to` (Q1) versus history writes, the WAL read-back and index application; model the drainer throughput as a function of the batch of versions per step and compare with the measured 5.4k rows/s; (iv) the "spiral": does a larger overlay make each later drain step slower (say which cost depends on the TOTAL overlay size and which only on the drained range).

Propose, in words, a bound that works for large chunks and fast ingest (bound by entries or bytes in the undrained window, not versions; adaptive drain batch; GC cost proportional to the drained range), the tunable it needs, and the smallest change that fixes the observed 1M behaviour. State what a CI measurement would have to show to accept it (the existing workflow `perf-gate.yml` with `job=scale-envelope`, `scale_mode=scaling`, `scale_loader=batch`, `scale_scaling_rows=...` prints `overlay_len` before and after the drain and the hot scan time).

## Deliverable

ONE new file `docs/dev-artifacts/reports/2026-12-06-2141-gc-and-backpressure-design.md`: Q1 (call chain with the complexity of each step, the dominating term with file and line in this repository and in scc, the verdict on each candidate, the proposed design and the comparison table, the guard test), Q2 (the bound in its unit, the abandonment mechanism, the drainer throughput model, the spiral, the proposed bound), then "what is unknown and the smallest measurement that settles it". At most 300 lines.

## Out of scope, do NOT touch

Every other file, production code, tests, workflows, dependencies, versions. No build, no test, no cargo command is needed in this lane.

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
