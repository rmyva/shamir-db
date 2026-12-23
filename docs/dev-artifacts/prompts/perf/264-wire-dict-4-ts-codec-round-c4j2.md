# 264 - WIRE-DICT-4 TS CODEC round C4j-2: Pagination, SelectItem, ConstraintsDto, CreateIndexOp and the QueryValue parity (plan `docs/dev-artifacts/design/wire-dict-4-ts-codec-c4b-plan.md`, round C4j, second part; task #2140)

Strategy: ONE rush executor session `c4j2-1` on branch `wire-dict-4-ts-c4j2` (worktree `wire-dict-4-ts-c4j2`), base = branch `wire-dict-2-integ` at `14e23303b`. NO sibling TypeScript round runs at the same time (the other lanes in flight are Rust test lanes, a scale-measurement lane and documentation). CI `ts unit` and the Rust vector test were green on `4570cb892` (ts unit 2214 passed); `14e23303b` only adds Rust tests and one earlier brief.

## What this round is, and the facts that make it possible now

The first part of round C4j (merged) delivered `QueryValue`, `InsertedRecord`, `InsertOp`, `UpdateOp`, `SetOp`, `UpdateSelect`, `UpdateReturnMode`, `SchemaMigrationStatusRequest` (167 selected types, 12 adapters, `numeric_vectors.json` 488 vectors = 340 accept + 148 reject, 223 standalone rows; read the TREE for the real numbers). Four types stayed out because no exact Rust golden pinned them. The Rust oracle round (brief 263) has now added the goldens, as Rust tests in the base, under `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/`:
- `Pagination::After` (members `Vec<QueryValue>` and `Option<RecordId>`): `read_side/tagged/pagination_tests.rs` (numeric and named twin bytes, rejects).
- `SelectItem` `Aggregate`, `AggregateFn`, `Function`: `read_side/tagged/select_item_tests.rs` (exact bytes per variant, rejects; the numeric null of a `FilterValue` is the unit index `00`, and a bare MessagePack nil `c0` in that slot is REFUSED as an invalid enum shape).
- `CreateIndexOp`: `ddl_side/create_index_op_tests.rs` (NOTE: `unique` and `sorted` carry only `serde(default)`, so they are ALWAYS written, `false` included: the minimal op is `fixmap6`, 23 bytes; the FTS tokenizer custom deserialiser accepts plain names, bare `ngram`, a positive ngram width and a stemmed language and refuses unknown ones).
- `ConstraintsDto` standalone: `ddl_side/constraints_dto_wire_tests.rs` (default is the 1-byte empty map, each member alone, all members; it has no `indexes` member).
- `QueryValue` decoder parity: `read_side/tagged/query_value_parity_tests.rs`: the Rust decoder accepts an `f32` marker (widened to `F64`) and a `bin` map KEY whose bytes are valid UTF-8 (it becomes a string key), refuses invalid UTF-8 in such a key, and the Rust encoder never emits either.
These Rust tests passed in CI on three OS (run 47632412248). They are your oracle: copy each hex literal into the TypeScript vectors ONLY after re-reading the Rust file and recounting.

Orchestrator decisions, binding for this round:
- D1. The TypeScript `QueryValue` adapter ACCEPTS what the Rust decoder accepts: an `f32` marker (decoded to a JavaScript number, as the `F64` form) and a `bin` map key that is valid UTF-8 (decoded to the string key); invalid UTF-8 in a key is REJECTED. It never ENCODES either. These forms are non-canonical (the Rust encoder never emits them), so they do NOT go into `numeric_vectors.json` (the shared vectors are canonical and round-tripped by the Rust vector test): pin them with TypeScript unit tests that cite the Rust oracle file and test names.
- D2. Operand markers (`$query`, `$fn`, `$cond`, `$expr`, a `$query` with `path`) in write slots are classified by the Rust PLANNER after decoding (`planner.rs` around lines 381-397 and 469-535 of the engine query crate), not by the wire codec, which keeps them as `QueryValue` data (`set_op_tests.rs`, `execute_oracle_tests.rs`). The TypeScript codec preserves the maps as data and does NOT classify them. Say so in one comment at the `QueryValue` adapter and in the report; do not build a classifier.

## Scope and order (items are independent where the code allows; an item you cannot finish is skipped and reported with its reason)

1. The `QueryValue` parity (D1): change the existing adapter `wire-dict/adapters/impl/c4j/query-value.ts` (and the primitives it uses, if a reader change is needed: `primitives/reader.ts` is at 999 lines and must NOT grow, so any new reader logic goes into a new small file in a folder with room, `primitives/` count first) plus TypeScript unit tests in `wire-dict/__tests__/rounds/c4j/` (file prefix `c4j2-`).
2. `Pagination` (both variants; `After` needs the `QueryValue` adapter and the `RecordId` adapter that already exist), `ConstraintsDto`, `CreateIndexOp`, `SelectItem`: for each, the generated row in `ids/generated/nested.gen.ts` (update BY HAND following the generator output byte for byte; recount against the emit functions; the drift test is the oracle), accept vectors derived from the Rust goldens (every skipped-member combination the oracle pins), the reject vectors the oracle pins (cite file and test), a round trip, a wrong-shape test per type. For `SelectItem`: the members whose type is `FilterValue` use the existing C4e adapter; if an operand-bearing `FilterValue` form of a member is not pinned by the Rust golden, keep that form OUT and report it.
3. The root variants and later-round types that this unblocks: report them (do not wire them).
4. VECTORS AND COUNTS: append the new accept vectors as ONE contiguous block at the end of `numeric_vectors.json` (`family` equal to the type name, canonical, even hex), then the reject vectors, the Rust dispatch arms in `vector_tests.rs` for the new standalone types, and every pinned TypeScript total updated to the REAL numbers of your tree (list each number you change).

## What this round does NOT do

No type of rounds C4k, C4l, C4m (`FieldRuleDto`, `QueryRecord`, `Select`, `AddSchemaRuleOp`, `CreateTableOp`, `QueryResult`, `ReadQuery`, `SetTableSchemaOp`, `BatchResponse`, the schema migration chain, `BatchOp` and its component), no `execute`/`tx_execute`, no wiring into `client.ts`, the transports, builders, napi or e2e; no change of the Rust production code, the snapshot, any Rust test other than the vector dispatch arms in `vector_tests.rs`, any CI workflow or selector, `package.json`, a Cargo manifest, a version or a dependency; no change of `MAX_SKIP_DEPTH`, `SLICE_DEPTH_BUDGET` or any writer default; no visibility widening; no inline `#[cfg(test)]` module; no operand-marker classifier (D2).

## File and layout rules (binding, checked on the merged tree)

7 direct entries per folder and 1000 lines per file at most. Files at the limit that must NOT grow: `ids/__tests__/ids-drift.test.ts` (1000 lines), `primitives/reader.ts` (999), `ids/generate-nested.ts` (997, so any new generator logic goes into a NEW file in a folder with room, never into this file; if no folder has room, say so and stop that item). FULL FOLDER: `wire-dict/__tests__/rounds/` already has 7 entries (`base-standalone-vectors.ts`, `c4d/`, `c4e/`, `c4f/`, `c4hi/`, `c4j/`, `grammar/`): create NO new entry there; your tests and tables go into the existing `rounds/c4j/` folder (2 files now; at most THREE new files, names prefixed `c4j2-`). New adapters, if any are needed, go into `wire-dict/adapters/impl/c4j/` (2 files now) with tests in `wire-dict/adapters/__tests__/c4j/`. `root/__tests__/root-nested-standalone.test.ts` (499 lines) imports the per-round tables: one import and one spread line for your table there and nothing else. Edit shared files by APPENDING at the end of the list, table or array; never reorder, rename or reformat an existing line. THREE independent mirrors of the selection rule exist and must be kept in agreement with the generator by you: `ids/__tests__/ids-drift.test.ts`, `ids/__tests__/adapter-mirror.ts` and `ids/__tests__/ids-c4gh-mirror.test.ts` (the first is at the line limit: put any change that grows it into the second or third, or tell me which line you could not place).

## Read first, completely (then start editing: reading for more than a quarter of the run before the first edit is the failure mode of the earlier executors of this program)

The plan sections 1-6; `wire-dict/ids/` (both generators, `nested-seeds.ts`, the generated modules, all tests); `wire-dict/adapters/` (all files and tests: twelve adapters exist as the pattern, the C4j `query-value.ts` and `inserted-record.ts` first); `wire-dict/root/` (`nested.ts`, `payload.ts`, `common.ts`); `wire-dict/primitives/`; `wire-dict/__tests__/vectors.test.ts`; `wire-dict/__tests__/rounds/c4j/` (the previous part of this round: your pattern); the five Rust oracle files named above; `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json` and `vector_tests.rs`.
Selection rule (unchanged, fail-closed): a type joins iff its numeric bytes are pinned by exact golden literals checked against the real Rust encoder, every widening of the generator is seeded by an oracle, and the generator and ALL THREE mirrors agree.

## Acceptance (observed in CI `ts unit` and the Rust vector test, never run locally)

Every item skipped or finished is reported; the TypeScript compiles by careful reading (you cannot run `tsc`: re-read every touched file line by line for imports, types and optional narrowing before you report); the pinned totals match your tree.

## Report additions (on top of the generic report rules below)

FIRST LINE: whether any worker or sub-agent ran a build, a test or any project code (it must not). Then per item: done or not and the exact reason; the list of types inside the slice and outside it with the reason of each exclusion; for every byte rule the Rust oracle file and test name that pins it; every hand-copied hex literal with its byte count and how you recounted it; the list of TypeScript files you re-read line by line; every open question; every file you touched and the direct-entry count of every touched folder.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py` (it reads only Git-listed files: say which new files it could not see and count the entries of every folder you added a file to). No cargo command is needed in this lane. An exit code from before the last edit is not a result.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
