# 193 - INDEX-BUILD-SUPERLINEAR: find the mechanism by reading the code (task #2141, read-only recon)

Strategy: ONE rush executor session `recon-2141-1` on branch `recon-2141` (worktree `recon-2141`), base = `origin/master` at `ffceb826a`. READ-ONLY on the product: you write exactly ONE new file, the report `docs/dev-artifacts/reports/2026-12-06-index-build-superlinear.md`. Sibling lanes run in other worktrees (a scale-measurement lane, an oracle lane, crash and isolation test lanes); you touch none of their scopes.

## Observed symptom (measured, do not re-derive)

`CREATE INDEX` on a loaded table: at 20,000 rows every family finishes in 1.0-2.8 s (measured by the scale-envelope harness in CI); at 100,000 rows the repository's own bench `crates/engine/shamir-engine/benches/durability/f78_writer_latency.rs` recorded about 140-160 s for the families that block writers (unique, sorted, FTS, functional, vector) against about 150 ms at 5,000 rows; at 1,000,000 rows NO family finished within the 30 minute phase bound, including the online regular (hash) index, whose build is meant to run without blocking writers. Growth from 20,000 to 1,000,000 rows (50x) is at least 650x: clearly worse than linear. The 1M phase ran with a PACED concurrent writer (one insert every 8 ms, at most 2,000 rows) and the load itself took about 43 s. The harness lives on another branch (`scale-envelope-1m`: `crates/engine/shamir-engine/benches/scale_envelope/`, files `build.rs`, `writer.rs`, `fixture.rs`); you cannot read it from your tree, the paragraph above is what you need from it.

## What to establish (evidence from code, with file and line for every claim)

1. The build path of `CREATE INDEX` for each family: regular (online), unique, sorted, FTS, functional, vector. Start from the DDL entry in the engine (grep `create_index`, `IndexBuildDriver`, `backfill`, `in_flight_create`, `dirty_sets`, `is_build_in_flight` under `crates/engine/` and `crates/index/`) and follow it down to the per-row work. For each family say: how rows are enumerated (full scan, chunks, snapshot per chunk?), what is done per row, what shared structure each step touches (overlay, journal, MVCC version chain, registry, interner, a `Vec` that is cloned or re-sorted, an `O(N)` `len()` on an scc container, a lock held across the scan, a per-row transaction or per-row fsync or flush).
2. Name every step whose cost depends on the number of rows already processed or already in the table (a quadratic candidate). For each candidate give the code, the complexity you derive, and a back-of-envelope check against the measured numbers above (does an O(n^2) with the per-step constant implied by 20,000 rows reproduce about 150 s at 100,000 and more than 1800 s at 1,000,000? Show the arithmetic). Rank the candidates by how well they explain ALL the measured points, not one.
3. The interaction with the concurrent writer: could the paced writer itself make the build superlinear (dirty-set growth, catch-up replay, writer-versus-backfill contention)? State whether the superlinearity needs the writer or exists without it, from the code; if the code cannot decide it, say so and give the smallest CI measurement that would decide it using the existing harness (for example a DDL-only phase without a writer at 100,000, 200,000 and 400,000 rows to read the growth exponent), with the exact environment variables or the missing switch.
4. Fix options: for the top candidate(s) a concrete change (which function, what replaces it), the expected complexity afterwards, the risk (what invariant it touches: online-build correctness, crash safety of the build, MVCC visibility), what test would prove it, and a size in working days. Separate "cheap and local" from "needs a design". Say which options are safe for a 0.1.0 release and which should be documented as a limit instead.
5. Anything else you notice in the same code path that is a correctness risk (not performance), stated separately and briefly.

## Rules for this lane

No edit of any file other than the report. The report is at most 200 lines, in English, with a one-paragraph verdict first (mechanism named, or "not established" with the best two hypotheses and the measurement that separates them). A claim you did not read in code is marked as an inference.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
