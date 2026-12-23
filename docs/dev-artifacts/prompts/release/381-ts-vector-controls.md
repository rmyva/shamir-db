# 381 - TypeScript wire-dict vector and golden controls after the integration merge (task #2030)

Strategy: ONE executor, edit the files yourself (do not start sub-agents, do not wait on anything). Own worktree and branch `ts-vectors-2210`, based on `wire-integ-2210`. The orchestrator gates, commits and pushes. Nothing may be built, tested or run (no `npm`, `tsc`, `vitest`, no cargo): CI runs `tsc --noEmit` first (ONE type error fails the whole job) and then `vitest`.

## Why

The integration branch merged several TypeScript/Rust wire-dictionary lanes at once; the CI TypeScript unit job (`ts unit`, vitest) fails on controls and goldens that were never run against the merged state. The shared Rust vectors (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`) are the byte-exact oracle (produced by the real Rust encoder); the TS tests must agree with them. Fix the TESTS to state what the bytes and the generated tables truly say (never edit `*.gen.ts` by hand; seeds only when a real seed bug is proven and reported).

## The failing tests (CI text, paths relative to `crates/client/shamir-client-ts/src/core/support/wire-dict/`)

1. `root/__tests__/root-nested-standalone.test.ts` "every nested accept vector reads to its EXACT named form and re-encodes byte for byte": `313 nested vectors`, two mismatches:
   - `insertop-values`: the decoded `InsertOp` now carries the new member `on_conflict: null` (field key 4 of `InsertOp`, added by the on_conflict closure); the test's `expected` object lacks it. Add `on_conflict: null` to every `InsertOp` expectation in this file.
   - `readquery-nested-cond`: decoded `where` is `{"variant":"eq","field":["status"],"value":{"variant":"Cond",...}}` but the test expects `"variant":"cond"` at the where level. Decode the vector's hex by hand against the Filter variant ids in the generated table and the Rust type (`Filter` and `FilterValue` in `crates/query/shamir-query-types/src/filter`) and decide which side is right; the Rust vector is the oracle, so normally the TS expectation is wrong (an `eq` filter whose VALUE is a `Cond` expression). Fix the expectation (or, if the hex proves the opposite, the codec path) and say which in the report.
2. same file, "the nested families are exhaustive over the shared vectors and the generated tables": received list has 305 names, expected 312. Find the 7 vector names missing from the received side (the family grouping or the filter in the test drops them) and make the test's family map cover exactly the JSON vectors that belong to the nested slice; if some vectors legitimately belong to another family, say so.
3. `__tests__/rounds/c4j/c4j-controls.test.ts` "InsertOp skipped records_idmsgpack and select stay holes and re-encode canonically": decoded value has `on_conflict: null`, expected lacks it: add it (and check the canonical re-encode bytes the test pins: `on_conflict` absent/nil must re-encode as the Rust encoder does for `None`: read `insert_conflict_tests.rs` in `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/roots_side/` for the exact skip rule).
4. `__tests__/rounds/c4j/c4k-controls.test.ts`:
   - "every remainder golden round trips through the slice codec byte for byte": received list has 31 names, expected 27: the extra names (`field-rule-full`, `field-rule-keyset-min...`, ...) come from the round-2 additions; update the expected list from the JSON `family`/`type` selection the test uses (derive the exact names from the JSON, do not copy the printed prefix).
   - "every remainder exclusion is enumerated by name": the exclusion inventory (read-family `Filter`/`FilterValue` rows with reasons) must equal what the test computes from the snapshot; compare both and fix whichever is stale.

## Not in scope

The tests `ids/__tests__/ids-c4gh-mirror.test.ts`, `ids/__tests__/ids-drift.test.ts`, `root/__tests__/root-ext-enum-vectors.test.ts`, `__tests__/rounds/c4f/c4f-controls.test.ts`, `__tests__/rounds/c4hi/c4hi-controls.test.ts` (another executor owns them: do not edit them), any Rust file, any dependency or version, visibility widening.

## Layout and hygiene

At most 1000 lines per source file (if an edit would push one over, move a block into a new sibling file), at most 7 direct entries per folder (count untracked files). Re-read every changed file for TypeScript type errors (a `let x = new Uint8Array(...)` later reassigned from a `Uint8Array`-typed call needs an explicit `Uint8Array` annotation), unused values and relative import depth.

## Report (at most twelve lines)

Per failing test (1..4): fixed (cause, what you changed, which side was right) / not fixed (why); exact files touched.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
