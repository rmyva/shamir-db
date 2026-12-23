# 467 - SW3 repair: two TypeScript reader counterexamples of the subscription path (task #2264, under #2030)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `sw3-fix-ts-2210`, based on `batch-n-2210` (the third wire batch, not yet landed; it contains the TypeScript subscription demux, grant and data readers of lane SW3, the registry vectors of lane SW6a and the research report below). The orchestrator commits and pushes. Nothing may be built or tested (no npm, tsc, vitest, node test run).

## What and why

Research report `docs/dev-artifacts/reports/2026-12-13-live-matrix.md`, section 4 last paragraph "two TS counterexamples for the owning lane" (read sections 3 and 4 in full). Folder: `crates/client/shamir-client-ts/src/core/support/wire-dict/adapters/impl/c4k/subscription/` (files `grant-slot.ts`, `data.ts`, `grant.ts`, `ids.ts`, `push.ts`, tests in `__tests__/`).

1. **Missing wrapper.** The standalone `decodeBatchGrantRoot` (`grant-slot.ts` about lines 149-185) goes straight from the DbResponse variant id 3 into the bare batch walk, and so does its test fixture (`__tests__/grant-slot.test.ts` about lines 105-120). The Rust wire contract has the intervening field-0 wrapper: `{3: {0: BatchResponse}}` (`81 03 81 00 <batch>`; see `DB_RESPONSE_BATCH_NUMERIC` in `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/roots_side/response_tests.rs` about lines 555-600 and the registry vectors in `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json` about lines 3872-3876). The reader must accept the wrapped form and refuse the bare batch, an absent wrapper and extra members.
2. **Keys version field.** Keys rows use field 3 for the VERSION, but `readRowBody` (`data.ts` about lines 88-121 and 142-147) takes the field-3 branch that is the VALUE branch of Records and throws for Keys. Vectors `numeric_vectors.json` about lines 3885-3887 (snapshot and live Keys). Fix the member-id dispatch so Keys rows read key + version correctly, with absent vs nil, snapshot version zero vs live journal keys, and every refusal class unchanged.

## Deliver

- Fix both readers and make the TEST FIXTURES derive from the shared vectors by name (read `numeric_vectors.json` at runtime as the existing vectors tests do; never edit the JSON, the snapshot or any generated table; never hand-type hex). The full-wrapper vector and the snapshot and live Keys vectors must run through the PRODUCTION receive path of the grant slot reader / data reader (the same functions the demux and the public handle call), not only through the standalone helper.
- Add negative cases that fail on the old behavior: bare batch without the wrapper refused; wrapper with a wrong variant id refused; Keys row with the version in field 3 accepted and the key list intact; a Records row unchanged. Keep every existing class (`decode`, `invalid-identifier`, `invalid-shape`, ...) exactly as the Rust reader assigns it.
- Sweep for the same two mistakes in neighbouring helpers of the folder (`grant.ts`, `push.ts`, `ids.ts`) and fix or report them.

## Hard constraints

- Write set: that folder and its `__tests__` only. No Rust, no JSON vectors, no generated tables, no manifests, no dependency/version change; do not touch the demux or transport files of other lanes (report instead).
- Layout: files under 1000 lines, folders at most 7 entries (the folder has 5 files + `__tests__`: you may NOT add a file next to them; put new tests into the existing `__tests__/` folder, which has 4 entries). Strict TypeScript: indexed access under `noUncheckedIndexedAccess`, exhaustive switches, readonly arrays, ESM `.js` import suffixes, no `any`, no unused locals or parameters; re-read every changed file for errors the compiler would catch.
- Allowed local checks only: `python -I scripts/ci/check_layout.py`, reading, throwaway standard-library `python -I` scripts (for counting vector rows and checking UTF-8/JSON). NO build, NO test.

## Report (at most ten lines)

What changed (files, line counts), the exact member ids of the wrapper and of the Keys row, each new test and which old behavior it fails, anything found in neighbouring helpers, `check_layout.py` exit code, anything uncertain (strict-TS and behavior are verified by CI `ts unit`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
