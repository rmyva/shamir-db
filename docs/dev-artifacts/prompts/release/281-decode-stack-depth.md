# 281 - DECODE-STACK-DEPTH (task #2144, follow-up of #2132): can hostile bytes overflow the stack of a RELEASE server or client?

Strategy: one read-only research executor (role `research`), own worktree and branch `research-decode-stack-2144`, based on `master`. You change NO code. The only file you create is the report named below.

## Evidence that raised the question (observed in CI, fork run 47699098328, Linux, DEBUG test profile)

Decoding a hostile frame whose unknown field holds an array nested 1024 levels deep (`RequestEnvelope::from_msgpack`, `RequestEnvelopeView::from_msgpack`, `ResponseEnvelope::from_msgpack`, `ErrorEnvelope::from_msgpack`, and the handshake `auth_init` decode in `shamir-transport-tcp`) aborted the process: `thread 'hostile-decode-worker' has overflowed its stack` (SIGABRT) on a default 2 MiB thread. `rmp-serde` 1.3.1 allows 1024 levels by default (`depth: 1024`, `Error::DepthLimitExceeded` beyond) and recurses on the thread stack. Whether a RELEASE build with the real thread stack sizes survives the same input is NOT known.

## What to produce (one file: `docs/dev-artifacts/reports/2026-12-06-decode-stack-depth.md`)

1. For every entry point that deserializes bytes controlled by a remote peer or by a file someone else wrote (server pre-auth and post-auth paths, the Rust and Node clients, WAL and backup readers, WASM host return values), list: the decoder (rmp-serde, serde_json 128-level default, bincode, toml, hand-written recursion such as `QueryValue`, filters, ignored-value skipping), the depth bound that applies with `file:line`, and the thread it runs on with the stack size that thread really has (tokio worker threads, `spawn_blocking`, any `thread::Builder::stack_size`, `Runtime::Builder::thread_stack_size`, the main thread, the platform defaults on Windows, Linux and macOS).
2. For each, a verdict: SAFE (bound times a justified per-level frame size fits the stack with margin), UNSAFE (a concrete input of at most the frame limit overflows) or UNKNOWN (say what is missing). Estimate the per-level frame size from the source (number of recursive frames per nesting level, locals) and from any measurement already in the repository; label estimates as estimates.
3. The frame and message size limits that bound how deep a hostile payload can be at all (cite the constants), because a 1 MiB frame can hold roughly 1 million nested single-element arrays.
4. The cheapest robust mitigation per UNSAFE or UNKNOWN row, for example `Deserializer::set_max_depth(N)` on every rmp-serde deserializer built from untrusted bytes, with N justified from the deepest legitimate message in the types, or running the decode on a dedicated larger-stack thread. State what a change would touch (files) but do NOT make it.
5. A precise CI experiment that turns UNKNOWN into measured: test names, the thread stack to use, the release profile, the existing workflow input or job to run it through (read `.github/workflows/` and `scripts/ci/`; say if none exists), expected pass criterion.

Separate OBSERVED facts (with `file:line`) from INFERRED ones and from "not checked". A claim you did not read in the code is not a result.

## Out of scope, do NOT touch

Any file other than the report; versions, dependencies, workflows, `CHANGELOG.md`.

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
