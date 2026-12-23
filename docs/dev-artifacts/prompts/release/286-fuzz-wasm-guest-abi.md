# 286 - FUZZ-WASM-GUEST-ABI (task #2150, follow-up of #2132 / #2143): hostile-input tests for the guest-to-host boundary of the wasm host

Strategy: one rush executor, own worktree and branch `fuzz-wasmhost-2150`, based on `master`. Scope (only these paths): `crates/wasm/shamir-wasm-host/src/wasm/bindings` and `crates/wasm/shamir-wasm-host/src/wasm/wasm_function` plus NEW test folders next to them (the modules are private: the tests live INSIDE the crate as `tests/` folders of those modules, wired by the parent `mod.rs` with `#[cfg(test)] mod tests;`; do NOT widen the visibility of any item, copy a tiny helper instead). Sibling lanes (do not touch): module admission (`fuzz-wasm-2132`), the shamir language compiler, the engine-validator decoder.

## Why

The inventory report `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md` (branch `research-untrusted-inventory-2143`; read it with `git show research-untrusted-inventory-2143:docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md`), rows for `wasm-host` ("database requests, embedded languages and guest ABI"), and its lane 5, list the guest return pair (pointer and length into guest memory) turning into a MessagePack `QueryValue` (`wasm_function/call_exec.rs` near line 239), `decode_guest_params` (`bindings/call.rs`), the host database and global bindings (`bindings/db.rs`, `globals.rs`, `batch.rs`, `http.rs`) and `decode_guest_error` (`bindings/raise.rs`, cap `MAX_GUEST_ERROR_MESSAGE_BYTES`) as guest-controlled input with no hostile-input lane. Read that section first; verify its citations in the code.

## What to build

Seeds come from `wasm_function/guest_io.rs` `encode_params` (near line 118) and the host value encoder (near lines 37-46), exercised through an in-process test guest (a tiny WAT or a test module compiled by the crate's own test helpers; do NOT write a new module-admission suite). Oracles specific to this surface: a guest memory extent (pointer plus length) outside the linear memory, overflowing `u32`, or overlapping the end of memory is refused with a typed error or trap, never a host panic or an out-of-bounds read; the host decoded-value budget and the guest memory extent are DISTINCT limits (one does not stand in for the other); a refusal or trap leaves no retained host state (reservations released, the function instance reusable or cleanly poisoned as documented); nested MessagePack returned by a guest beyond the decoder depth is refused, not a stack overflow; `decode_guest_error` never reads beyond its cap.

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

`cd <WORKTREE> && ` then `cargo fmt -p shamir-wasm-host` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-wasm-host --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> ffceb826a`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
