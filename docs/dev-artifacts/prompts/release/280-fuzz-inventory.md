# 280 - FUZZ-INVENTORY (task #2143, follow-up of #2132): which parsers of untrusted bytes are still not covered by a hostile-input lane

Strategy: one read-only research executor (role `research`), own worktree and branch `research-untrusted-inventory-2143`, based on `master`. You change NO code. The only file you create is the report named below.

## Why

Ten hostile-input lanes exist for #2132: TypeScript wire decoder (fuzz-ts), Rust root/numeric decoder (fuzz-root), replication seed and its stream reader (fuzz-seed), connect envelopes + TCP framing + handshake wire (fuzz-conn), WAL segment and replay (fuzz-wal), online backup manifest (fuzz-manifest), logical dump (fuzz-dump), WASM module admission (fuzz-wasm), vector snapshot + index meta envelope (fuzz-index), interned record decoder + RecordView (fuzz-record). Before the 0.1.0 decision the owner needs to know what is NOT covered.

## What to produce (one file: `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md`)

1. A table of EVERY place where bytes or strings that come from outside the process or from a file written by someone else are parsed: network frames (tcp, ws, http, ipc transports), handshake and SCRAM messages, query wire (numeric and named MessagePack, JSON), session tickets, TLS/cert/key material loaded from disk, config files (TOML, JSON, environment), backup, dump, seed and snapshot files read at restore or import, WAL replay, WASM modules, replication stream, client SDK decoders (TypeScript, Rust, Node binding), CLI and shell input. One row per entry function: crate, `file:line`, decoder library or hand-written parser, the size/depth/count caps that exist (cite the constant with `file:line`), and whether one of the ten lanes above covers it today (name the lane and the test file, or "uncovered").
2. Rank the uncovered rows by exposure (pre-auth network > post-auth network > files read at restore or import > local config) and by risk class (unbounded recursion, allocation from a declared length, quadratic time, panic on index or unwrap).
3. List every recursive structure walk over untrusted input (serde, rmp-serde, serde_json, toml, bincode deserializers and hand-written recursion): the depth bound that applies, or "none found", and the kind of thread it runs on.
4. Recommend at most six further lanes, each with a non-overlapping scope (crate paths), the seeds to use (encoder output of the same crate, never hand-typed bytes), and the risk it would test.

Separate OBSERVED facts (with `file:line`) from INFERRED ones and from "not checked". A claim you did not read in the code is not a result.

## Out of scope, do NOT touch

Any file other than the report; versions, dependencies, workflows, `CHANGELOG.md`.

## Time bound

One run. Start from `Cargo.toml` members and the transports; use `grep` for `from_slice`, `from_reader`, `deserialize`, `decode`, `from_str`, `parse`.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
