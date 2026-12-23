# 462 - TS-TABLES-ONCE: build the root and nested decode tables once per type, not once per message (task #2104, under #2030)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `ts-tables-once-2210`, based on `batch-n-2210` (the third wire batch assembled but not landed; it holds every TypeScript decoder lane of the program). The orchestrator commits and pushes. Nothing may be built or tested. Another executor (`ts-reconcile-2210`) edits TypeScript TEST files and one adapter (`adapters/impl/c4k/seed-status-reply.ts`) at the same time: do NOT touch those, and do not edit any `__tests__` file that already exists except to add cases at its end if truly needed (prefer a new test file).

## What and why

This is a refactoring with ONE boundary: **behavior, decoded values, error classes, error messages and thrown error types do not change at all**. Only where the immutable tables are built moves.

Confirmed by reading (line numbers on your base):
1. `crates/client/shamir-client-ts/src/core/support/wire-dict/root/common.ts`, `decodeRootValue` (about line 484): on EVERY call it builds `idToWire` (a `Map<number, string>`) and the `variants` array (one `ExternalEnumVariant` per entry of the root table, with the payload reader looked up in `payloadReaders` or the `unsupportedPayload` fallback) from the constant root table. The table, the payload readers and the root name are module constants per root (`root/request.ts`, `root/response.ts` and the other roots call it with module-level `TABLE`, `PAYLOAD_READERS`).
2. `.../root/nested.ts`, `readSliceValue`, the externally tagged enum branch (about lines 150-205): on EVERY call it maps `extTable.variants` to a fresh `ExternalEnumVariant[]` whose `readPayload` closures capture `depth` and `type`, and then does a linear `extTable.variants.find(...)` for the decoded id.

Do: build the immutable per-type structures once and reuse them: a lazy cache keyed by the table object (a `WeakMap` or a module-level `Map` keyed by the root name / type name; pick the one that is correct for the call shape and say why in one comment). For the nested branch the `readPayload` closures depend on the per-call `depth`: keep the cached part free of per-call state (rows, id lookup `Map`, the unit/newtype/struct classification) and pass the per-call `depth` through the smallest explicit seam that keeps the cache immutable (for example the variant rows hold a payload reader that takes the depth as a second argument, adapted at the single call site) rather than closing over it. Reading state (`StrictReader`), depth and the `UnsupportedRootVariantError` decision stay local to each message. Frozen (`Object.freeze`) cached structures where the types allow it. No global mutable state that two concurrent decodes could race on; a cache entry is created once and never changed afterwards (JS is single-threaded, but keep the invariant explicit).

Keep `readExternalEnum` and its signature as they are unless the depth seam truly needs a change; if you must change `readExternalEnum`'s variant type, change it additively and update every caller (grep them all, including adapters under `adapters/impl/**`).

## Hard constraints

- No build, no test, no npm/tsc/vitest/node run. Local checks: reading, `python -I scripts/ci/check_layout.py`, throwaway standard-library `python -I` scripts. Re-read every changed file for strict-TS errors the compiler would catch (indexed access under `noUncheckedIndexedAccess`, exhaustive switches, readonly arrays, ESM `.js` import suffixes, no `any`, no unused locals or parameters).
- LAYOUT: the folder `.../wire-dict/root/` holds exactly 7 entries (`__tests__`, `common.ts`, `index.ts`, `nested.ts`, `payload.ts`, `request.ts`, `response.ts`): you may NOT add an entry there. Keep the code in the existing files (each stays under 1000 lines; `common.ts` has 560), or put a new helper file in a folder that has room (count it yourself, untracked included) and follow the repo rule of one primary export per file. No edits to Rust, generated tables (`ids.gen.ts`, `nested.gen.ts`), the snapshot, the vectors, manifests, dependencies or versions.
- Public exports of `root/index.ts` and the signatures of `decodeRootValue`, `encodeRootValue`, `readSliceValue`, `writeSliceValue` stay as they are.
- A test that proves the new property is welcome but optional: a NEW test file under `root/__tests__/` (check that folder's entry count first; if it is at 7, put it in an existing sibling topic folder or skip the test and say so) that decodes the same bytes several times, interleaves two different roots, and asserts equal results and that a decode error leaves the next decode unaffected. Never hand-type expected bytes: take them from an existing test's constants by import.

## Report (at most ten lines)

Files changed (with line counts), the exact cache design and key for each of the two sites, how the per-call depth reaches the cached readers, every caller of `readExternalEnum` you checked, the layout check exit code, anything uncertain (an observable behavior difference you could not rule out is a stop-and-report, not a guess).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
