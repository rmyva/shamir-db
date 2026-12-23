# 382 - regenerate the TypeScript nested slice tables after the export receipt family became indexed (task #2030)

Strategy: ONE executor, do the work yourself (do not start sub-agents, do not wait on anything). Own worktree and branch `ts-regen-2210`, based on `wire-integ-2210`. The orchestrator gates, commits and pushes. Allowed to RUN: only the existing code generators that write `crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generated/*.gen.ts` (they are file generators, not builds or tests; find the exact command in `crates/client/shamir-client-ts/package.json` and the headers of `ids/generate-ids.ts` / `ids/generate-nested.ts`). Everything else is forbidden: no `vitest`, no `tsc`, no `npm install`, no cargo, no git mutation.

## Why

The snapshot `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` changed in the last integration step: the five export types `ExportStartReceipt`, `ExportStatusReceipt`, `ExportCancelReceipt`, `ExportFailure`, `ExportPhase` are now `verdict: indexed`, `impl: derived` and reachable. The TS generator derives the nested slice tables from the snapshot, so the committed `ids/generated/nested.gen.ts` (and possibly `ids.gen.ts`) is stale: CI `ts unit` now fails 16 tests in 6 files, all of one cause: committed tables differ from a regeneration, and pinned lists/counts derived from the tables moved.

## What to do

1. Run the nested generator (and the ids generator if its output also changes: compare by running it) so the committed `*.gen.ts` equal a fresh regeneration from the CURRENT snapshot. Never edit a `*.gen.ts` by hand.
2. Check that the new rows are right: the five export types must now appear in the slice tables as the selection rule dictates (derived plain structs with terminal members and the two unit enums); if the generator does something unexpected for them (a member type it cannot place), report the exact finding instead of forcing it.
3. Then fix every pinned list/count in the tests that is derived from the tables and now differs. Derive each value from the REGENERATED tables and the snapshot, with a short derivation comment; never copy a CI number. The failing tests (CI names, relative to `crates/client/shamir-client-ts/src/core/support/wire-dict/`):
   - `ids/__tests__/ids-drift.test.ts`: "regenerating from the snapshot reproduces the committed nested.gen.ts exactly" (fixed by step 1), "SLICE_ENUMS holds exactly the ALL-UNIT plain enums of the slice, with wire names in declaration order", "SLICE_STRUCTS holds exactly the derived plain structs of the slice", "the slice is exactly the rule closure with the pinned shape and impl constraints", "a mutated NAMED-form enum-level fact alone does not evict an oracle seed".
   - `ids/__tests__/ids-c4gh-mirror.test.ts`: "a transparent newtype over [u8; 16] stays out of the regenerated tables", "the Vec<FieldPath> pair seeds are never enum-variant keys and an unseeded Vec<FieldPath> enum variant member fails closed", "the empty grammar variant-form seeds admit no externally tagged enum gain".
   - `ids/__tests__/nested-adapters.test.ts`: "admits an adapter member only if its enclosing struct is seeded", "the independent fixed point with adapter membership reproduces every committed slice table".
   - `__tests__/rounds/c4f/c4f-controls.test.ts`: "regenerating from the snapshot reproduces the committed nested.gen.ts exactly", "SchemaMigrationTarget stays the only C4F addition; SchemaMigrationStatusRequest rides it from round C4j", "the exact SelectExpr Box member stays admitted on the seeded enum".
   - `__tests__/rounds/c4hi/c4hi-controls.test.ts`: "the Vec<FieldPath> widening is exact and fail-closed".
   - `__tests__/rounds/grammar/grammar-controls.test.ts`: "no externally tagged enum variant rides the new member forms (empty variant-form seeds)", "removing the pinned double-option annotation evicts BufferConfigPatch AND AlterBufferConfigOp".
   Most of these re-run the independent mirror/fixed point over the mutated snapshot and compare with the committed tables, so they should go green once step 1 is done; fix only what still differs by derivation (for example hard-coded lists of slice members, counts of enums/structs, the "148 types" style totals).
4. The mirror files (`ids/__tests__/adapter-mirror.ts`, the pinned member facts) may need the five export types added when the independent mirror disagrees with the generator on them: decide by the rule text in the generator headers which side is right and fix the wrong one.

## Constraints

No dependency or version change, no visibility widening, no Rust file. At most 1000 lines per source file (`ids-drift.test.ts` is at 999: if an edit would grow it, move a block into a new sibling file) and at most 7 direct entries per folder (count untracked files). Re-read every changed `.ts` file for TypeScript type errors (CI runs `tsc --noEmit` before vitest: one error fails the job; `let x = new Uint8Array(..)` reassigned from a `Uint8Array`-typed call needs an explicit annotation) and unused values.

## Report (at most twelve lines)

What each generator run changed (rows added/removed in the tables), per failing test: fixed (how) / not fixed (why), exact files touched, and anything in the tables for the export types that looks wrong.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
