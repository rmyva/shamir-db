# 439 - wire dictionary lane 8: schema-migration reply family (reply IDs 5-7) and the two nested changes-since rows (tasks #2072 #2028)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `wn8-migration-2210`, based on `land-bwo-2210` (upstream master plus the not yet landed wire batch). The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Step 7 of the numeric wire dictionary converts the reply DTOs. The ledger shard `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_7.txt` still lists nine pending names: `SeedRepositoryStatus`, `ChangesSinceEvent`, `ChangesSinceRecordChange` and the six `SchemaMigration*` types (`ApplyResult`, `PlannedOperation`, `PlanResult`, `InFlight`, `AppliedEntry`, `StatusResult`). The previous lane (the `wn1` commits `2c7ea733e`, `09810f578`, `ac958cf1c`, `a59da851c` and the later repairs `8b9be92c7`, `95c04cb9c`, `4c664e7cf`, `84585dd03`, visible in `git log` of your branch) converted `ChangesSinceResponse` as typed reply ID 4: study that work as your TEMPLATE (carrier `Q/read/core/query_record.rs`, ids `Q/read/receipts/typed_reply_id.rs`, decode `typed_reply_dto_decode.rs`, the expected-slot readers of the Rust client, result-size accounting, snapshot, ledger, vectors, tests).

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-10-wire-next.md` (path key at the top of section 1; rank 1 row of section 3; section 4 decisions), `docs/dev-artifacts/design/wire-dict-2-reply-boundary.md` (rounds R5 and R6), `wire-dict-2-reply-boundary-review.md` (items 8, 9, 13), `wire-dict-2-step-7-reply-dtos.md` (the per-type producer and reader traces, section 5 oracles).

## Deliver (reader first, writer second)

1. Round R5: `SchemaMigrationAppliedEntry`, `SchemaMigrationInFlight`, `SchemaMigrationApplyResult` (reply ID 5), `SchemaMigrationStatusResult` (reply ID 7). Round R6: `SchemaMigrationPlannedOperation`, `SchemaMigrationPlanResult` (reply ID 6), including the warning type the plan carries. Do R5 completely before R6. If R6 does not fit, deliver R5 whole and report R6 precisely; a half-converted family is not delivered.
2. For every type: the actual PRODUCER (the server projection that builds the reply today, `schema_migration` plan/apply/status paths under `crates/engine/shamir-db/src/shamir_db/` and the server admin handlers) to the actual READER (the Rust client expected-slot decode). Named bytes stay byte-identical (the captured named fixtures decide); the numeric typed form is selected only for a numeric request, exactly like ID 4. Preserve warnings and their spellings, presence of optional fields, checksums (numeric DTO: fixed array of 32 bytes; named: Bin, as today), and `in_doubt_reason` (decision O2: present from the first numeric form, no dropped-field intermediate form). The persisted journal event is a DIFFERENT type: do not touch its bytes.
3. Result-size accounting: do not charge these replies as the fixed 512 bytes of a flat record (the wn1 lane changed `query/batch/{exec/exec_scope.rs,runner/result_size.rs,runner/query_value_serializer.rs}`: reuse its mechanism).
4. The two nested changes-since rows `ChangesSinceEvent` and `ChangesSinceRecordChange`: commit `84585dd03` kept them pending on purpose. Read it and the ledger code (`ledger/status.rs` and its tests) to find why, then close them correctly: convert or classify with a drift proof and fixtures, never by deleting a row from an inventory and never by weakening the ledger rule that a type cannot be both classified and pending.
5. Snapshot and ledger: you are the SOLE owner of `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, `ledger/shards/step_7.txt`, `ledger/hooks.txt` (strictly sorted `owner<TAB>hook` inventory) and `V/{numeric_vectors.json,vector_tests.rs}` for this lane. The scanner needs `REGISTERED_HELPER_TARGETS` rows scoped by file stem (for example `ops::write::types`); follow what wn3 did. Update the snapshot by hand the way the snapshot tests expect (read the snapshot tests and the step-7 design first); expected generated-TS delta (`T/core/support/wire-dict/ids/generated/*.gen.ts`) must be described in the report: the orchestrator regenerates them (you cannot run Node and must not hand-edit generated files).
6. `SeedRepositoryStatus` stays pending and its reply ID 3 stays reserved (neither emit nor accept): the real replication-status envelope is typed by a later lane after a research report. Do not classify it to empty the shard.

## Hard constraints

- Numeric stays opt-in; the server keeps accepting BOTH forms; named bytes unchanged; nothing activates a new reply ID on a live path before the Rust reader supports it; never retry a write because its reply failed to decode.
- Write set: `Q/` (read/, admin/types/, wire/), the server/db/engine/client files the traces name (smallest set that carries the producer and the Rust reader), the dictionary snapshot, the ledger, the vectors. NO TypeScript edit (another lane owns `wire-dict/` TS in parallel), no transport or handshake change, no default flip.
- No dependency or version change (no crate, npm package, action, tool or image pin); no tag or release; no manifest change. Where the work seems to need one, say so in the report and stop that part.
- Red oracles: a test you write that finds a real defect gets a fix at the narrowest layer keeping wire and disk formats, or is kept as a `red_*` oracle with the repository's RED ORACLE doc line and reported; never weaken an assertion.
- Layout: at most 1000 lines per file, at most 7 entries per folder (count yourself), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run. Re-read every changed file at the end for imports, privacy, unused items, module paths, `cfg(test)` gating, and for names lost while shortening files.

## Report (at most fifteen lines)

What changed (files, line counts) per type; each oracle and what breaks it; for each of the nine shard names: converted, classified or still pending and why; the expected delta of the generated TS tables and of the snapshot; deviations from this brief with evidence; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
