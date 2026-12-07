# 290 - FUZZ-VECTOR-DELTA-RELOAD (task #2154, follow-up of #2132 / #2143): hostile-input tests for persisted and peer-supplied formats

Strategy: one rush executor, own worktree and branch `fuzz-vectorload-2154`, based on `master`. Scope (only these paths): `crates/index/shamir-vector/src/snapshot` and a NEW test folder (count the entries first; the existing streaming acceptance tests have a `hostile_input/` folder: do NOT touch its files, add a sibling topical folder). Do NOT edit `vendor/hnsw_rs`. Sibling lanes (do not touch their scopes): the vector manifest, sidecar and chunk lane (`fuzz-index-2132`, files under `snapshot/tests/streaming_acceptance/hostile_input`), the index-core persisted formats (`fuzz-idxcore-2156`), the shamir-index persisted formats (`fuzz-idxstate-2157`).

## Why

The inventory report `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md` (branch `research-untrusted-inventory-2143`; read it with `git show research-untrusted-inventory-2143:docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md`; its path abbreviations such as `B/`, `S/`, `D/` are defined in its notation section and its coverage key lists which lanes already exist), rows `vector` `src/snapshot/load.rs` `decode_delta_chunk` (bincode `MetaEnvelope<Vec<DeltaOp>>`; `REPLAY_BATCH_LIMIT` 128 is a replay batch, not a payload depth or length limit) and the HNSW reload path `load_snapshot_with_intent` into the vendored `hnsw_rs` loaders (`load_hnsw`, `load_description`, `load_point_data`, `load_point_graph`: per-element and aggregate ceilings not checked), are listed as uncovered parsers of untrusted bytes (lane `U`). Read that section first; verify its file and line citations in the code before you rely on them, and check the coverage key before you write a test for a row that an existing lane already covers.

## What to build

These are PERSISTED formats read at open, restore or recovery time: the bytes come from a damaged or hostile store, backup or peer, not from a network listener. Seeds come ONLY from the crate's own writers/encoders (write a real value through the crate's public or crate-visible path into an in-memory or temporary-directory store, then read the stored bytes back). Oracles common to this lane: a damaged record yields a typed error and never a panic, a hang, an unbounded allocation or a silently different value; a declared count or length is checked against the remaining bytes BEFORE reserving memory; a reader that ignores trailing bytes or has no checksum is reported as a finding with file and line, never silently accepted in the test; after a refusal the store state is unchanged and other records still read.

Seeds: a real snapshot written by the crate's own snapshot writer (a small index, a few vectors, with at least one delta chunk). Oracles specific to this surface: every mutation of the delta chunk payload (a declared op count above the remaining bytes, a vector length above the dimension, an unknown op tag, trailing bytes) is a typed refusal and leaves the loaded index unchanged; mutations of the HNSW graph and data sections of the snapshot (count, layer, neighbor-id and dimension fields rewritten by PARSING the real header the writer produced) are refused or fail the integrity check BEFORE a proportional allocation; record what the reload allocates for a section that declares 2^32-1 points or neighbors, and report any path that allocates in proportion to a declared count as a finding with file and line (the vendored loader is read-only for this lane: say so in the report).

## Properties for every case (test code only, std only, deterministic)

1. A test-only xorshift PRNG with fixed seeds written in the test folder; no new dependency and no `cargo-fuzz`.
2. Seeds come ONLY from a producer in the lane's own crate (the real encoder, builder or fixture of that crate); NEVER hand-typed hex or byte literals (hand-typed bytes were wrong in every earlier lane). Start the suite with an accepted-seed control: `decode(encode(x)) == x` compared as DECODED VALUES, plus bytes where the encoder is canonical.
3. Mutations of every accept seed: the EMPTY prefix and every proper prefix; a single-byte replacement by 00, ff, 7f, 80 at every offset (stride above 512 bytes); inflated declared lengths and counts rewritten by PARSING the real header (the maximum the field allows, one above what the buffer holds, `u32::MAX`), not by scanning raw bytes; nesting beyond the documented bound built by repetition; N pseudo-random byte strings. Choose N so the new tests add about 5 seconds.
4. Every case ASSERTS its outcome: a typed refusal (check the error kind) or `Ok` whose decoded value is compared with what the seed says. A discarded result is a defect of the test.
5. Termination: each case runs under a 2-second watchdog whose expiry fails the test with the case name and the input as hex (at most 128 bytes); say plainly that a CPU loop that never awaits cannot be preempted by it.
6. Allocation: grep for an existing `#[global_allocator]` in the test binary first and report what you found. Never add a second one. If none exists, use a counting allocator that counts ONLY on the thread that armed a thread-local flag around one synchronous case (so parallel tests cannot disturb it); otherwise assert instead that the documented cap is enforced BEFORE allocation, citing the constant with file and line.
7. State after a refusal: nothing was published, no reservation leaked, a state machine did not advance (assert it through the crate's own observable state).
8. A failing case prints its name, offset, byte and the input as hex (at most 128 bytes) in the assertion message.
9. Suspected production defects are findings: keep the test as the oracle (a red CI is the evidence), do NOT weaken it and do NOT change production code; list each with file and line.

## Mistakes that earlier lanes made (executors cannot compile; read every file once for these classes)

* `clippy.toml` bans `std::collections::HashMap`/`HashSet` and `HashMap::new`: use `shamir_collections::TFxMap`/`TMap` with `::default()`. No new `#[allow]`. All `use` at the top of the file, none inside a function. No unused function, import or fixture helper (dead code fails `-D warnings`). A misplaced `.unwrap()` (`f.unwrap()(x)` instead of `f(x).unwrap()`). A `[a(), b()]` array of two different types. An import path that does not exist (read the real path in the crate before using it). A hand-computed byte offset of a layout (compute it from the encoder, never pin an offset by arithmetic). A "flip" that does not change the byte (skip it). `tokio::time::timeout(..)` built outside the runtime context: build it inside `block_on(async { .. })`. Deep nesting of 1024 levels needs a bigger thread stack (use `thread::Builder::stack_size` of 32 MiB for decode workers), but depth far beyond the bound must be refused by the decoder's own limit.
* Layout: at most 7 entries per folder, at most 1000 lines per file, one primary item per file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`. Count the entries of every folder you add a file to FIRST; use a new subfolder `hostile_input/` when full. `scripts/ci/check_layout.py` ignores untracked files: list the untracked files you added in the report.

## Acceptance (observed in CI, never run locally)

The crate's `cargo test` jobs pass in CI except the cases you deliberately keep as red oracles for suspected production defects (each listed in the report with file and line). The report lists the number of cases per property, the cap constants found with file and line, and every path you can see that would panic, hang, recurse without a bound or over-allocate.

## Out of scope, do NOT touch

Production code, `Cargo.toml` (no new dependency: if the crate lacks a dev-dependency you need, say so in the report instead), lockfiles, workflows, documents, versions, `CHANGELOG.md`, any file outside the scope paths above.

## Time bound

One run. Read the inventory section, the crate's existing tests and the production entry points first, then write.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-vector` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-vector --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> ffceb826a`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
