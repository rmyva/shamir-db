# 380 - TypeScript wire-dict pinned counts and exhaustiveness lists after the integration merge (task #2030)

Strategy: ONE executor, edit the files yourself (do not start sub-agents, do not wait on anything). Own worktree and branch `ts-counts-2210`, based on `wire-integ-2210`. The orchestrator gates, commits and pushes. Nothing may be built, tested or run (no `npm`, `tsc`, `vitest`, no cargo): CI runs `tsc --noEmit` first (ONE type error fails the whole job) and then `vitest`.

## Why

The integration branch merged several TypeScript/Rust wire-dictionary lanes at once. The CI TypeScript unit job (`ts unit`, vitest) now fails on pinned counts and exhaustiveness lists that were correct before the merge: the generated tables and the shared Rust vectors gained entries (the `InsertOp.on_conflict` field with the types `InsertConflict` and `ConflictAction`, the cursor/DDL structs reachable through the cursor roots, extra root vectors), and these tests were never run. Fix the TESTS (and only if a real generator/seed bug is proven, the seeds; never edit `*.gen.ts` by hand) so they state the true value.

## Rule for every fix

Derive the true value from the source of truth and write it with its derivation in the nearby comment: the snapshot `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, the shared Rust vectors `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`, the generated tables under `crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generated/`. Do NOT copy the CI's observed number blindly: confirm by counting in the source (the JSON has `family`/`type`/`kind` fields; the tables are TS objects). If the true value differs from what CI printed, say so in the report.

## The failing tests (CI text, paths relative to `crates/client/shamir-client-ts/src/core/support/wire-dict/`)

1. `ids/__tests__/ids-c4gh-mirror.test.ts` > "round 373: the generated InsertConflict rows are exactly the snapshot rows, and ConflictAction is the bare-id enum": expected row type `Vec<String>`, received `string-array`. Check how every OTHER row in the same mirror spells a string-array field and use that spelling (the generated table is the truth).
2. `ids/__tests__/ids-drift.test.ts:775` "the slice is exactly the rule closure: 148 types ...": `expected 53 to be 52`. Find what the pinned 52 counts (read the assertion's context) and recount from the generated table; update the pin AND the "148 types" title/total if the closure total changed.
3. `root/__tests__/root-ext-enum-vectors.test.ts` "the supported payload variants equal the generated table keys, plus the unit variants": expected a list of 18 names, received 19 (starts `cancel_cursor`, `change_password_challenge`, ...). Find the one extra name in the generated root table and add it to the expected list (check it is a real DbRequest variant in the snapshot).
4. same file, "every root accept vector is handled or in the explicit count-checked outside list": `rootAccepts.length - outside.length` expected 54, received 57. Recount the root accept vectors in the JSON, list the three extra ones, and either they are handled by the test's table (then update the number and the comment that derives it, line ~226) or they belong in `outside` (then add them with their reason).
5. `__tests__/rounds/c4f/c4f-controls.test.ts:72` "the closed seed list is exactly the five types": received six, the extra is `QueryResult`. Check why the seed generator now lists it (it is reachable through the cursor roots) and make the expected list and its title ("five" -> the true count) match the seeds.
6. same file, "the adapter-membership parent seed is exactly StatusRepository and the addition gate is closed": received 17 parents, expected 12 (new: `AddSchemaRuleOp`, `CreateTableOp`, ...). Re-derive the closed parent set from the seeds file `c4k-seeds.ts` and `ids/pinned-member-facts.ts` and update.
7. `__tests__/rounds/c4hi/c4hi-controls.test.ts:96` "the six seeded structs are exactly the round additions, in snapshot key order": `expected 33 to be 31`. Same recount against the seeds and the snapshot key order.

## Not in scope

The tests `root/__tests__/root-nested-standalone.test.ts`, `__tests__/rounds/c4j/c4j-controls.test.ts`, `__tests__/rounds/c4j/c4k-controls.test.ts` (another executor owns them: do not edit them), any Rust file, any dependency or version, `#[allow]`, visibility widening.

## Layout and hygiene

At most 1000 lines per source file (the largest here is `ids-drift.test.ts` at 999: if your edit grows it, move a block into a new sibling file), at most 7 direct entries per folder (count untracked files). Re-read every changed file for TypeScript type errors (a `let x = new Uint8Array(...)` later reassigned from a `Uint8Array`-typed call needs an explicit `Uint8Array` annotation), unused values and relative import depth.

## Report (at most twelve lines)

Per failing test (1..7): fixed (the derived true value and where you derived it) / not fixed (why); exact files touched; anything CI printed that you could not confirm from the sources.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
