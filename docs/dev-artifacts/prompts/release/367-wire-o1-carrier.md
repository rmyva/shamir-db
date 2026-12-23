# 367 - typed reply carrier at the record slot and the export family (task #2072 step 7, decision O1)

Strategy: one rush executor, own worktree and branch `wire-o1-2210`, based on `wire-integ-2210`. The orchestrator gates, commits and pushes. Nothing may be built, tested or run.

## Why

Decision O1 (design `docs/dev-artifacts/design/wire-dict-2-reply-boundary.md` sections 1.3 and 1.4, review `wire-dict-2-reply-boundary-review.md`, step-7 inventory `wire-dict-2-step-7-reply-dtos.md`): the sixteen step-7 reply DTOs travel as VALUES inside `BatchResponse.results` records, so the typed boundary is a record-slot envelope, not new `DbResponse` roots. In NUMERIC mode a record at the reply-record slot is exactly one unsigned-id map `{reply_type_id: DTO}`; in NAMED mode the bytes stay today's `QueryValue` projection unchanged. Pinned unsigned reply ids: 0 export start receipt, 1 export status receipt, 2 export cancel receipt, 3 RESERVED (`SeedRepositoryStatus`: neither emitted nor accepted, row stays pending), 4 changes-since response, 5/6/7 migration apply/plan/status. At a typed slot reject `Direct`, wrong or reserved ids and malformed envelopes with typed errors and NO fallback; in a generic slot the string `"0"` and `{}` remain data. The review notes that `ReplyProjection { legacy, typed }` cannot simply be placed into `Vec<QueryRecord>`: the real carrier, its named serialization and nested results (batch and for-each projection) must be settled BEFORE any family is emitted.

## What to deliver

1. Settle and implement the carrier in `crates/query/shamir-query-types/src/read/core/query_record.rs` (hand-written enum and visitor: a new variant is an ordinary declaration change; keep `Direct`, `Inserted`, `IdBytes` byte-identical) and the engine places that match on record kinds (`crates/engine/shamir-engine/src/query/batch/runner/result_size.rs`, `exec/exec_scope.rs`, nested Batch/ForEach projection): size accounting and nested projection must treat the new carrier exactly like a record of the same named size; list every other exhaustive `match` on `QueryRecord` you changed (search the workspace).
2. The decode side classifies ONLY by the grammar (unsigned id in the pinned table gives the DTO; unsigned id outside it, second entry, malformed payload give typed errors from the strict-ids machinery, not new ad-hoc strings). No heuristics.
3. Enable ONLY the export family (ids 0, 1, 2): the producer (`crates/server/shamir-server/src/engine/db_handler/repo_admin/{execute.rs,support/export_gate.rs}`) builds the typed value once and emits per mode, and the Rust client reader (`crates/client/shamir-client/src/client/session/mux/export.rs`) reads the typed form; named bytes stay byte-identical to the current `receipt_value` projection. Ids 3 and 4 to 7 stay declared-but-not-emitted with a test that they are refused. Do NOT touch `query_result.rs`, push activation or subscription grants.
4. Update the wire dictionary snapshot and ledger shards (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_7.txt`, `hooks.txt`, status files) only for what is really converted; the pending count must drop exactly for the converted DTOs and the loader must still reject empty shards.
5. Tests (separate `tests/` files): exact named projection (golden bytes unchanged), numeric golden for each export id, mixed typed and data records in one batch under different aliases, wrong/reserved/unknown id refusals, malformed envelope refusals, and a real export producer to reader parity round trip in both modes.
6. NOT in scope: changes-since and migration families, the Seed row, any dependency or version, new crate, `#[allow]`, visibility widening, TS code and `numeric_vectors.json` (the TS lane owns it: if a vector is needed, say so in the report).
7. Layout: at most 1000 lines per file, at most 7 direct entries per folder (count untracked files), one primary item per file, `mod.rs` re-exports only.

## Acceptance (observable in CI)

`cargo clippy --all-targets -D warnings` and `cargo fmt --check` clean for `shamir-query-types`, `shamir-engine`, `shamir-server`, `shamir-client` (and any crate with a changed `match`); their lib and integration tests pass on Linux and Windows; the wire-dictionary scanner and ledger tests pass; layout and rust-guard pass.

## Report (at most twelve lines)

The settled carrier (types, where named and numeric serialization live), every exhaustive match changed, ids enabled and refused, ledger counts before and after, line and entry counts, open design points left for the reviewer, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
