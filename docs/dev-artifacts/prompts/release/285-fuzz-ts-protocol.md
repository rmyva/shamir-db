# 285 - FUZZ-TS-PROTOCOL (task #2148, follow-up of #2132 / #2143): hostile-input tests for the ordinary TypeScript client protocol layer

Strategy: one rush executor, own worktree and branch `fuzz-tsproto-2148`, based on `master`. Scope (only these paths): `crates/client/shamir-client-ts/src/core/protocol`, `crates/client/shamir-client-ts/src/core/support/interner-ops.ts` and `crates/client/shamir-client-ts/src/platform`, EXCLUDING `core/support/wire-dict` (lane `fuzz-ts-2132` owns it). New test files only, in a NEW folder `__tests__/hostile/` next to the code under test. Sibling lanes (do not touch): the Rust transport lanes.

## Why

The inventory report `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md` (branch `research-untrusted-inventory-2143`; read it with `git show research-untrusted-inventory-2143:docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md`), rows for `client-ts`, says the ordinary peer framing and MessagePack decoding of the TS client (`core/protocol/framing.ts`, the WebSocket framer, the record id-msgpack helpers of `interner-ops.ts`, the Node IPC platform reader that copies the buffered prefix on partial arrivals) have no hostile-input coverage. Read that section first; verify its citations in the code.

## What to build (test code only, deterministic, no new package)

1. A test-only xorshift PRNG with fixed seeds, in the new test folder.
2. Seeds only from the module's own producers: `core/protocol/framing.ts` `encode` (near line 173), `WsFramer.send` (near line 288), `core/support/interner-ops.ts` `encodeRecordIdMsgpack` (near line 36). NEVER hand-typed hex.
3. Mutations: the empty prefix and every proper prefix; a single-byte replacement by 0x00, 0xff, 0x7f, 0x80 at every offset (stride above 512); inflated declared lengths and counts rewritten by parsing the real header (the maximum, one above what the buffer holds, 0xffffffff); chunking: every split point of every seed delivered as separate arrivals must give the same result as one arrival; N pseudo-random byte strings (about 5 seconds in total).
4. Properties: the decoder returns a value or throws the module's typed error (never `RangeError`, never another `Error` class, never undefined behaviour); it terminates (a per-case 2-second check naming the case); a declared length above the remaining bytes is refused BEFORE any allocation proportional to it (assert with a declared 2^32-1 length in a short buffer and check that heap growth with `process.memoryUsage()` stays small); accepted seeds round-trip as DECODED VALUES; for the Node IPC reader, count the bytes copied when a seed arrives in 1-byte chunks and assert it is not quadratic (a bound derived from the seed length); a failing case prints its name, offset, byte and the input as hex (at most 128 bytes).
5. Suspected defects are findings: keep the test as the oracle (a red CI is the evidence), do NOT weaken it, do NOT change production code; list each with file and line.

## Rules

`npm`, `tsc` and `vitest` are NOT run locally (CI runs `ts unit`). Layout: at most 7 entries per folder, at most 1000 lines per file; count the entries of every folder you add a file to first. No machine path in any file. Imports at the top. Comments as short as possible. In the earlier TS lane the typical mistakes were: a missing import (tsc), an inverted accepted/refused check, wrong hand-typed bytes, checking a property on the wrong value shape (an array instead of the map inside it): re-read every file for these.

## Acceptance (observed in CI, never run locally)

`ts unit` passes in CI except cases deliberately kept red as oracles for suspected production defects (listed with file and line). The report lists the number of cases per property and every path you can see that would throw an untyped error, loop, over-allocate or copy quadratically.

## Out of scope, do NOT touch

Production code, `package.json`, lockfiles, dependencies, vitest config, workflows, documents, Rust code, `CHANGELOG.md`, versions, `core/support/wire-dict`.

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
