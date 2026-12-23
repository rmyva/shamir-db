# 277 - WIRE-DICT-4 TS CODEC round C4k: read query, schema ops and query result (plan `docs/dev-artifacts/design/wire-dict-4-ts-codec-c4b-plan.md`, round C4k; task #2030)

Strategy: ONE rush executor session `c4k-1` on branch `wire-dict-4-ts-c4k` (worktree `wire-dict-4-ts-c4k`), base = branch `wire-dict-2-integ` at `0d4f8949a`. No sibling TypeScript codec round runs at the same time; the sibling lanes in flight are test-only fuzz lanes (the TypeScript one adds files only under a NEW folder `wire-dict/__tests__/hostile/`; do not touch it) and Rust test lanes.

## What this round is

Round C4k of the plan (row C4k, section 4): the eight types `FieldRuleDto` (the `flatten` grammar with the 21-field `FieldRuleWire` table, a hand-written adapter under `adapters/`), `QueryRecord` (adapter), `Select`, `AddSchemaRuleOp`, `CreateTableOp`, `QueryResult`, `ReadQuery`, `SetTableSchemaOp`, and the root variants `create_cursor` (DbRequest), `cursor_page` and `record` (DbResponse) whose closure completes after this round. Its prerequisites are merged on the base: C4j (`ConstraintsDto`, `SelectItem`, `Pagination`, `QueryValue`, `CreateIndexOp`), C4g (`GroupBy`, `OrderBy`, `Temporal`), C4c (`TableRef`, `TransactionInfo`, `RecordId`), C4h (`CorruptRecordRef`). Plan estimate: about 16 new vectors. Rounds C4l, C4m and the `batch`, `tx_batch`, `execute`, `tx_execute` variants are NOT part of this round.

## Verify the prerequisites against the TREE before writing anything

The plan is a snapshot; the tree is the truth. For each of the eight types check, and report in a table: (a) the Rust converted-oracle file that pins its numeric bytes with exact golden literals under `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/` (read it, recount the bytes); (b) whether every type it references is already inside the TypeScript slice (`wire-dict/ids/generated/nested.gen.ts`, the seeds); (c) the closed set of members the generator would admit. Selection rule (unchanged, fail-closed): a type joins iff its numeric bytes are pinned by exact golden literals checked against the real Rust encoder, every widening of the generator is seeded by an oracle, and the generator and ALL THREE mirrors agree. A type without an exact golden is SKIPPED and reported with the missing oracle (it becomes a Rust oracle task), not guessed. Do the same for the three root variants.

## Facts and decisions that bind this round (lessons of C4j and C4j-2, each cost a CI cycle)

- The generator closure currently keeps `Select` and `ReadQuery` OUT by a gate added in C4j-2 (the generator emitted a `Select` row the committed `nested.gen.ts` did not contain: 308 characters). This round lifts that gate for exactly the types it brings in, and the committed `nested.gen.ts` must equal what `generateNestedTables(snapshot)` emits, byte for byte. You cannot run the generator: trace it by hand for EVERY row you add or change, then re-trace; the drift test names the first differing character.
- Every hand-written pin moves with the new closed set: the slice type count, the extended-enum list, the adapter-membership list, the fixed-point name list, the vector totals (today `numeric_vectors.json` holds 562 vectors = 398 accept + 164 reject; read the TREE for the real numbers) and the Rust vector dispatch arms in `vector_tests.rs`. List every number you change. The independent mirrors (`ids-c4gh-mirror.test.ts`, `adapter-mirror.ts`, `ids-drift.test.ts`) are updated BY HAND from the Rust snapshot facts, never by copying generator code (that is what makes them independent).
- NEVER type a hex literal by hand without recounting: the earlier rounds had a fixstr length byte off by one (`a9` for a ten-byte string), ASCII digit codes typed instead of the byte, a `q` where the oracle has `s`, and seven `ff` bytes where eight were needed. For every vector: copy the bytes from the Rust golden, state the byte count, recount the length prefixes, and write the expected TypeScript value next to it from the SAME golden.
- Operand markers (`$query`, `$fn`, `$cond`, `$expr`) are classified by the Rust planner after decoding; the TypeScript codec keeps maps as data and does not classify (decision D2 of C4j-2). The `QueryValue` adapter accepts what the Rust decoder accepts (decision D1) and never encodes the non-canonical forms.
- A bare MessagePack nil `c0` in a `FilterValue` slot is refused as an invalid enum shape (the numeric nil of a `FilterValue` is the unit index `00`).
- The root variants `create_cursor`, `cursor_page`, `record` are wired into `root/request.ts` and `root/response.ts` ONLY if every type they reach is inside the slice after this round and an exact root golden exists in `numeric_vectors.json` or a Rust root oracle; otherwise report precisely what is missing.

## Scope and order (an item you cannot finish is skipped and reported with its reason)

1. The prerequisite table above, then the generator closure change in NEW files (see layout rules).
2. `FieldRuleDto` and `QueryRecord` adapters (hand-written, in `adapters/impl/`), with unit tests that cite the Rust oracle file and test names.
3. The generated rows and seeds for `Select`, `AddSchemaRuleOp`, `CreateTableOp`, `QueryResult`, `ReadQuery`, `SetTableSchemaOp` that the selection rule admits.
4. Accept vectors derived from the Rust goldens as ONE contiguous block at the end of `numeric_vectors.json` (`family` equal to the type name, canonical, even hex), then the reject vectors, the Rust dispatch arms in `vector_tests.rs`, and every pinned TypeScript total updated to the real numbers of your tree.
5. The root variants as stated above.

## What this round does NOT do

No type of rounds C4l and C4m (`BatchResponse`, the schema migration chain, `BatchOp` and its component), no `batch`, `tx_batch`, `execute`, `tx_execute` wiring, no wiring into `client.ts`, the transports, builders, napi or e2e; no change of Rust production code, the snapshot, any Rust test other than the vector dispatch arms in `vector_tests.rs`, any CI workflow or selector, `package.json`, a Cargo manifest, a version or a dependency; no change of `MAX_SKIP_DEPTH`, `SLICE_DEPTH_BUDGET` or any writer default; no visibility widening; no inline `#[cfg(test)]` module.

## File and layout rules (binding, checked on the merged tree)

7 direct entries per folder and 1000 lines per file at most. COUNT FIRST with `ls` and `wc -l`. Files at the limit that must NOT grow (verify the real numbers): `ids/__tests__/ids-drift.test.ts` (999-1000), `primitives/reader.ts` (999), `ids/generate-nested.ts` (1000), `ids/nested-seeds.ts` (1000): new generator logic, new seeds and new test code go into NEW files in a folder with room (never into these files; if no folder has room, say so and stop that item). FULL FOLDER: `wire-dict/__tests__/rounds/` has 7 entries: create NO new entry there; put the round's tests and tables into the existing `rounds/c4j/` folder (at most THREE new files, names prefixed `c4k-`) or another folder with room. New adapters go into the adapters implementation folder with room (count first). One primary export per file.

## Read first, completely (then start editing: reading for more than a quarter of the run before the first edit is the failure mode of the earlier executors of this program)

The plan sections 1-6; `wire-dict/ids/` (both generators, `nested-seeds.ts`, the generated modules, all tests); `wire-dict/adapters/` (all files and tests: the C4j `query-value.ts`, `inserted-record.ts` and the C4e filter adapter first); `wire-dict/root/` (`nested.ts`, `payload.ts`, `common.ts`, `request.ts`, `response.ts`); `wire-dict/primitives/`; `wire-dict/__tests__/vectors.test.ts`; `wire-dict/__tests__/rounds/c4j/` (the pattern of the previous round: its `c4j2-` files); the Rust oracle files of the eight types; `numeric_vectors.json` and `vector_tests.rs`.

## Acceptance (observed in CI `ts unit` and the Rust vector test, never run locally)

Every item skipped or finished is reported; the TypeScript compiles by careful reading (you cannot run `tsc`: re-read every touched file line by line for imports, types and optional narrowing before you report); the pinned totals match your tree; the committed `nested.gen.ts` equals the generator output by your hand trace.

## Report additions (on top of the generic report rules below)

FIRST LINE: whether any worker or sub-agent ran a build, a test or any project code (it must not). Then per item: done or not and the exact reason; the prerequisite table; the list of types inside the slice and outside it with the reason of each exclusion; for every byte rule the Rust oracle file and test name that pins it; every hand-copied hex literal with its byte count and how you recounted it; the list of TypeScript files you re-read line by line; every number of a pin you changed (old and new); every open question; every file you touched and the direct-entry count of every touched folder.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-query-types` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-query-types --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> 0d4f8949a`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
