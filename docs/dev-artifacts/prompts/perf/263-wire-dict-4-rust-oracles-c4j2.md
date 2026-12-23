# 263 - WIRE-DICT-4 Rust oracle round for C4j-2: exact goldens for Pagination, CreateIndexOp, SelectItem, ConstraintsDto and the QueryValue parity (task #2140)

Strategy: ONE rush executor session `wire-dict-4-oracle-c4j2-1` on branch `wire-dict-4-oracle-c4j2` (worktree `wire-dict-4-oracle-c4j2`), base = branch `wire-dict-2-integ` at `4570cb892`. RUST TESTS ONLY, in the crate `shamir-query-types` (and, only if the `QueryValue` type forces it, a test next to it in its crate). Sibling lanes in other worktrees, do not touch their scopes: a dependency-lockfile lane (`Cargo.lock`), a scale-measurement lane (`crates/engine/shamir-engine/benches/**`), a documentation lane. No TypeScript lane runs now: the TypeScript round C4j-2 starts AFTER this round and consumes your goldens.

## Why this round exists

The TypeScript round C4j (merged into the base) could not take four types and one behaviour into the numeric codec because no Rust golden pins their exact bytes. The fail-closed selection rule of the program: a type joins the TypeScript slice only if its numeric bytes are pinned by exact golden literals checked against the REAL Rust encoder and decoder. Your job is to produce those goldens, as converted-oracle tests in the style of the existing ones, and to report them so that the TypeScript round can copy the hex.

## Step 0, verify the prerequisites against the TREE before you write a byte (this is the lesson of the previous round: an executor judged items blocked from the brief and edited nothing)

For each item below, open the type and the existing oracle, and write in your report one line per item: "exists / missing" with file and line. Do not trust the line numbers in this brief; they are orientation only.

- `Pagination` (`crates/query/shamir-query-types/src/read/clause/limit.rs`): oracle `.../wire/codec/tests/derive/converted/read_side/tagged/pagination_tests.rs`. `LimitOffset` has exact bytes; `After` (members `Vec<QueryValue>` and `Option<RecordId>`) has only a typed-error case, no exact bytes.
- `SelectItem` (`.../read/core/select.rs`): oracle `.../read_side/tagged/select_item_tests.rs`. `Field`/`Expression` have exact bytes; `Aggregate`, `AggregateFn`, `Function` are excluded (comment at the end of that file): they carry `AggFunc`, `AggregateField` and `FilterValue` payloads (`deserialize_aggregate_input` is a custom deserialiser).
- `CreateIndexOp` (`.../admin/types/ddl/index_ops.rs`): custom `deserialize_fts_tokenizer`, a nested vector member; the only existing mention is inside `.../admin_side/schema_migration_op_tests.rs` (as a variant payload, not as a standalone golden).
- `ConstraintsDto` (`.../admin/types/db/schema_ops.rs`): used flattened inside `FieldRuleDto` (`.../ddl_side/field_rule_tests.rs`); no standalone golden with indexes.
- `QueryValue` (`shamir_types::types::value::QueryValue`, crate `shamir-types`): the decoder accepts an `f32` marker (rmp-serde `visit_f32` forwarding to `visit_f64`) and a `bin` marker as a map KEY (rmp-serde string visitor accepts bytes), while the Rust ENCODER never emits either. Establish from code (name the file and line) exactly what the decoder does for each, including what a `bin` KEY decodes to and whether invalid UTF-8 is rejected.

## What to build, in this order (each item independent; skip an item you cannot finish and say why)

1. `Pagination::After` goldens: exact numeric bytes AND exact named bytes (same twin technique as the existing `LimitOffset` cases in that file), for at least: empty `Vec<QueryValue>` with no `RecordId`; two values of different kinds (int, string, null) with no `RecordId`; the same with a `RecordId`; reject cases the code actually has (unknown member, positional payload), each class pinned like the existing `LimitOffset` rejects. Name every `QueryValue` slot encoding you pin (the passthrough that keeps string keys).
2. `SelectItem::Aggregate`, `AggregateFn`, `Function`: exact numeric and named bytes for each variant with the smallest payloads that exercise every member (including the custom aggregate input deserialiser and an `AggregateField` of each shape the type has, `FilterValue` literal and field-reference forms); reject cases the code has. If a payload kind (an operand-bearing `FilterValue` form) cannot be pinned from the code, pin the literal forms and report the unpinned form with the reason.
3. `CreateIndexOp` standalone: exact bytes for the smallest op, for an op with every optional member present, for the FTS tokenizer member in each form the custom deserialiser accepts (and the form it rejects), and for the nested vector member; reject cases (unknown member, positional).
4. `ConstraintsDto` standalone with indexes: exact bytes for the default (all members skipped), for each member alone, and for all members together, taken from the struct definition (read every `serde` attribute: skip rules, defaults, flatten); the `indexes` element type goes through its own golden; reject cases the code has.
5. `QueryValue` parity vectors in the Rust test layer: pin by test (a) decoding an `f32` marker in a `QueryValue` slot (value and resulting variant), (b) decoding a `bin` KEY in a map slot (what it becomes; invalid UTF-8), (c) that the Rust encoder never produces either. These tests document the real decoder; they must not change production code. Add them to the existing `QueryValue`/`InsertedRecord` oracle area or a new topical test file, wherever the 7-entry rule allows.
6. INVESTIGATION ONLY, no code: where does the Rust side classify operand markers (`$query`, `$fn`, `$cond`, `$expr`, a `$query` with a path) in the slots of insert, update and set? Known orientation: the planner (`planner.rs` around lines 381-397 and 469-489 of the engine query crate; find it with grep), not the wire decoder. State in the report: does the WIRE codec of `InsertOp`/`UpdateOp`/`SetOp` classify them (cite the oracle cases `execute_oracle_tests.rs` around lines 136-139, 287-288, 523 and `set_op_tests.rs`), or only the planner after decoding? What would the TypeScript side have to do to match, and what can it NOT know?

## Acceptance (observed in CI, never run locally)

The new tests compile under `cargo clippy -p shamir-query-types --all-targets -- -D warnings` and are intended to pass in the fork CI lib job of `shamir-query-types`. You CANNOT run them: derive every hex literal by hand from the encoder rules and the existing goldens, and recount each one (state the byte count of every literal and how you recounted it). The orchestrator runs CI and fixes a wrong literal from the failing output, so a wrong literal is cheap, an unreadable or untraceable one is not: put the member names next to each literal in comments (short) so a reader can see which bytes belong to which member.

## Layout (binding)

At most 7 direct entries per folder and 1000 lines per file. Count the folders first: `.../converted/roots_side/write_ops/` is already at 7 entries; `.../converted/read_side/tagged/` and the others may be close too. A new file goes into a folder with room or into a new topical subfolder with a `mod.rs` manifest (re-exports only). No inline `#[cfg(test)] mod`, no local `use`, one primary item per file, no new `#[allow]`, no visibility widening of an existing item.

## Out of scope, do NOT touch

Production code of any crate, `numeric_vectors.json` and `vector_tests.rs` (the TypeScript round adds vectors, a change there would break the pinned TypeScript totals), the wire dictionary snapshot, TypeScript files, CI workflows and the selector, versions and dependencies, the types of rounds C4k-C4m.

## Report additions (on top of the generic report rules below)

FIRST LINE: whether any worker or sub-agent ran a build, a test or any project code (it must not). Then: the Step 0 table (type, exists/missing, file:line); per built item done or not (reason); for every golden the hex, its byte count and the recount method; the exact decoder behaviour for item 5 with file:line; the item 6 findings; the direct-entry count of every folder you added a file to. Time bound: you have one run; reading for more than a quarter of it before the first edit is the failure mode of the previous round, so start with item 1 as soon as Step 0 is written.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-query-types` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-query-types --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> 4570cb892`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
