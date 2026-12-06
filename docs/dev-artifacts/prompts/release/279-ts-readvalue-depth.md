# 279 - TS-READVALUE-DEPTH (task #2142, found by task #2132): bound the nesting depth of `StrictReader.readValue()`

Strategy: one rush executor, own worktree and branch `ts-readvalue-depth-2142`, stacked on `fuzz-ts-2132` (which carries the red oracle test). Scope: `crates/client/shamir-client-ts/src/core/support/wire-dict/` only. Sibling lanes (do not touch): every other directory.

## Why (observed in CI, run 47693945754)

`readValue()` in `primitives/reader.ts` (lines ~714-771, plus `readMapEntries` ~816-825) recurses once per container level with no bound. The test `hostile-depth.test.ts` ("read path: 100000 levels of generic nesting ...") fails in CI with `RangeError: Maximum call stack size exceeded` where the codec's contract is a typed `WireStrictError` of kind `decode`. The sibling `skipValue()` is already iterative and bounded by `MAX_SKIP_DEPTH = 256` (matches Rust `MAX_RAW_WIRE_DEPTH`; the root value is depth one, a container deeper than the bound is a `decode` error: `valueDepth > maxDepth`). The only production caller of `readValue()` is `adapters/impl/c4j/query-value.ts:85`.

## What to change (production code, minimal)

1. Bound the nesting of `readValue()` / `readMapEntries()` by the same `MAX_SKIP_DEPTH` with the same rule (root = depth 1; a container whose depth exceeds the bound throws `decodeFail('generic value: nested depth budget exceeded')`, the same message shape `skipValue` uses with its `what` argument). Prefer a depth argument with a default, `readValue(depth = 1)`, passed as `depth + 1` to the recursion, so the public call shape does not change. The check happens before the recursion descends, so the JS stack never holds more than the bound.
2. `reader.ts` has 999 of 1000 lines. Keep it at or below 1000: free lines by moving a self-contained pure seam into a NEW file in the same folder (for example the table-depth helpers `depthOfType` and its callers' pure helpers near the top of the file, if they have no `this` dependency), re-exporting what other files import so no import elsewhere changes. Do not reformat or touch unrelated code; do not widen the visibility of any existing member.
3. No behaviour change for any input at or below the bound: every shared accept vector and every existing test must keep passing; `skipValue` is untouched.

## Tests (test code only, in the existing hostile test folder)

The red oracle (100,000 levels) stays as it is and must now pass. Add ONE new test file `hostile-read-depth.test.ts` (count the folder entries first; at most 7 per folder, use a new subfolder if full) with: exactly `MAX_SKIP_DEPTH` nested levels read by `readValue()` returns a value; `MAX_SKIP_DEPTH + 1` levels throws `WireStrictError` of kind `decode`; the same two cases for maps nested in arrays. Build the frames from the writer (`WireWriter.writeArrayHeader` / the existing `nestedFixarrayBytes` pattern), never hand-typed hex. Time budget per case 2 seconds.

## Acceptance (observed in CI, never run locally)

`ts unit` passes in CI; layout passes. The report states the line counts of every file you touched and the entry counts of every folder you added a file to.

## Out of scope, do NOT touch

Rust code, `package.json`, lockfiles, dependencies, vitest config, workflows, documents, `CHANGELOG.md`, versions, the other `__tests__/hostile` files except where the existing oracle needs no change.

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
