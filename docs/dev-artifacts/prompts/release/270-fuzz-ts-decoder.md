# 270 - FUZZ-UNTRUSTED-INPUT (task #2132, stage D of 0.1.0): hostile-input property tests for the TypeScript wire-dictionary decoder

Strategy: one rush executor per decoder, own worktree and branch `fuzz-ts-2132`, based on `wire-dict-2-integ`. This lane's scope is a NEW folder `crates/client/shamir-client-ts/src/core/support/wire-dict/__tests__/hostile/` (test files only). Sibling lanes, do not touch: the Rust root decoder lane (`crates/query/**`), transport and handshake lane (`crates/net/**`), WAL lane, backup manifest and logical dump lanes (`crates/server/**`, `crates/storage/**`).

## Why

The TypeScript client decodes numeric-form server replies and pushes in browsers and Node. Its decoder is new code. It must reject hostile bytes with its typed error (`WireStrictError` and its kinds), never loop, never recurse without a bound, never allocate from a declared length before checking it against the bytes that exist, and re-encode what it accepts. The Rust side gets the same evidence in a sibling lane; this lane uses the SAME shared vectors so both sides are checked against one corpus.

## What to build (test code only)

1. A test-only deterministic PRNG (xorshift with fixed seeds, written in the test folder; no new package) and a mutation helper.
2. Corpus: the 562 shared vectors in `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json` (read it the way the existing `vectors.test.ts` reads it; the accept vectors are the seeds). NEVER type a hex literal by hand: every seed comes from the vector file or from the encoder under test (hand-typed hex was wrong in every earlier lane).
3. Mutations of every accept seed: every proper prefix; a single-byte replacement by 00, ff, 7f, 80 at every offset (stride above 512 bytes); inflated declared lengths and counts of arrays, maps, strings and bin (the maximum, one above what the buffer holds, `0xffffffff`); deep nesting beyond the decoder's depth bound; N pseudo-random byte strings. Choose N so the new files add about 5 seconds to the unit run.
4. Properties for every case: (a) the decoder either returns a value or throws the typed error of the codec (never another `Error` type, never a `RangeError`, never a stack overflow, never `undefined` behaviour); (b) it terminates: a per-case time check of 2 seconds fails with the case name; (c) allocation: a declared length that exceeds the remaining bytes is rejected BEFORE any allocation proportional to it (assert by decoding with a declared 2^32-1 length in a short buffer and checking the thrown kind, and by checking heap growth stays small with `process.memoryUsage()` around such cases); (d) round trip: for every accept vector decode then re-encode returns the same bytes where the codec is canonical.
5. A failing case prints its name, the offset, the byte and the input as hex (at most 128 bytes) in the assertion message.

## Acceptance (observed in CI, never run locally)

`ts unit` passes in CI (never run `npm`, `tsc` or `vitest` yourself); the layout check passes (at most 7 entries per folder, 1000 lines per file; new logic in new files). The report lists the number of cases per property, the cap constants found with file and line, and every path you can see from reading that would throw a non-typed error, loop or over-allocate. Suspected defects are findings: keep the test as the oracle, do NOT weaken it and do NOT change production code.

## Out of scope, do NOT touch

Production code, `package.json`, lockfiles, dependencies, vitest config, workflows, documents, Rust code, `CHANGELOG.md`, versions.

## Time bound

One run. Read `vectors.test.ts`, the root decoder entry and the reader primitives first, then write.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
