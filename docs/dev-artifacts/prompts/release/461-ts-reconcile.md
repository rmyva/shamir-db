# 461 - TypeScript reconciliation after the registry lane: vector inventories, stale classes, one adapter classification (tasks #2030 #2073)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `ts-reconcile-2210`, based on `batch-n-2210` (the third wire batch assembled but not landed: all TypeScript lanes of the program merged: C4m adapters, the typed migration and replication-status reply adapters, the public readers, the subscription demuxes and readers, and the registry lane that has just added 27 accept and 23 reject rows to the shared numeric vectors). The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

The registry lane (SW6a) changed the shared vector JSON `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json` (read it at runtime in tests; do NOT edit it or any Rust, any generated table or the snapshot) and reported three TypeScript follow-ups it was not allowed to make, in other lanes' files. Nothing can be run here, so you must count and trace by reading and by throwaway standard-library `python -I` scripts over the JSON. Do exactly these, in `crates/client/shamir-client-ts/src/**` tests and adapter files only:

1. **Inventories pin the vector totals.** Several TypeScript tests hard-code counts derived from the JSON: for example `core/support/wire-dict/__tests__/hostile/hostile-substitutions.test.ts` (accept total 435 -> now 468, and the reject totals), `.../root/__tests__/root-nested-standalone.test.ts`, `.../__tests__/vectors.test.ts` (the registry lane already updated its own count), the round tests under `.../__tests__/rounds/**`, `c4k-controls.test.ts` partitions, any `*.test.ts` with a literal like 435, 615, 180, 213 that equals a vector count. Find EVERY such literal (search for the old totals and for the words "accept vectors"/"reject vectors"/"inventory"), recompute the true value from the JSON per the exact definition the test uses (family, type, kind, adapter-owned or not) with a script, and update the test. Prefer deriving the count at runtime from the loaded JSON when the existing test style allows it; otherwise update the literal and keep its independent-mirror meaning (a count pinned independently of the loader is the point of those tests: do not make a test trivially self-referential).
2. **Stale class assertion.** `.../__tests__/rounds/c4j/c4k-controls.test.ts` (near line 296) asserts a stale class for the row `seed-subscription-live-row-tag-string`: the registry lane re-pinned that row to bytes `81a130c0` (a genuine string row tag) with class `invalid-identifier` (Rust `SeedRowTagVisitor` raises `EXTERNAL_ENUM_INVALID_IDENTIFIER`). Update the assertion and remove any special case that existed only for the old row.
3. **One adapter classification.** `.../adapters/impl/c4k/seed-status-reply.ts` classifies a genuine STRING row tag as the `decode` class and its comment cites the old row. Make it raise the `invalid-identifier` class like the Rust visitor (find the same pattern in the neighbouring adapters, e.g. how an unsigned-integer-key reader is required for tags), keeping every other refusal and acceptance as is, and fix the comment.
4. **Sweep.** After 1-3, read the whole `vectors.test.ts` and every test that iterates the JSON rows for per-row special cases (overrides keyed by row name) and make sure none refers to a row that was renamed, re-pinned or removed by the registry lane (`git log` of the registry lane commit and `git diff` of the JSON show which rows changed). Remove dead overrides; do not add new ones without a Rust-side justification written in a comment.

## Hard constraints

- No build, no test, no npm/tsc/vitest/node run of tests. Local checks: reading, `python -I scripts/ci/check_layout.py`, throwaway standard-library `python -I` scripts. Re-read every changed file for strict-TS errors the compiler would catch (indexed access, exhaustive switches, readonly arrays, ESM `.js` suffixes, no `any`).
- No edits to Rust, the JSON vectors, the snapshot, generated tables, manifests, dependencies or versions; layout limits (files under 1000 lines, folders at most 7 entries, count untracked).
- Never hand-type an expected byte string; counts come from the JSON by script.

## Report (at most twelve lines)

Per item: files changed, old and new numbers with the exact definition each count uses (so the orchestrator can cross-check them against the JSON), the classification change, every dead override removed, anything uncertain; the layout exit code.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
