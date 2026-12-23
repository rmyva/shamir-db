# 449 - S8a: the real replication status as typed reply ID 8, reader side first (tasks #2072 #2028)

Strategy: ONE executor, do the work yourself (a research-grade analysis already exists; no sub-agents unless the run needs a bounded read-only check). Own worktree and branch `s8a-replstatus-2210`, based on `batch-m-2210` (upstream master plus the first wire batch plus the second batch: the schema-migration reply family with IDs 5-7, the TypeScript C4m adapters, the captured named status bytes of lane C, the Rust client codec options). The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-wire-close.md` (it is in your worktree): the path key at the top of section 1, then section 1 completely (what `replication_status` really returns, the two producer branches, the named record bytes, the readers, the decision "append reply-record ID 8, keep ID 3 forbidden, keep the old DTO as named-only compatibility with a negative reachability proof") and its ready brief S8 (the blockquote). The work is split in two lanes because the full S8 touches every reader at once; YOU deliver the READER SIDE and the registry; a later lane (S8b) wires the producer, the TypeScript reader, the shell and the napi leg. The decisions of section 1 bind you; do not reopen them.

The previous lanes already landed in your base (study them as templates, do not redo them): `Q/read/receipts/{typed_reply_id.rs,typed_reply_dto.rs,typed_reply_dto_decode.rs}` and `Q/read/core/query_record.rs` (carrier), the schema-migration family of lane wn8 (git log of your branch: commit `feat(wire): typed replies of the schema-migration family (reply IDs 5-7) ...`), the ID-4 changes-since slot of lane wn1 (expected-slot reader, `Client::execute_with_codec` in `R/client/api/request/execute.rs`, result-size accounting), and the frozen named bytes of both producer branches in `DB/execute/replication_seed/tests/lifecycle.rs` (lane C).

## Deliver (reader first, writer stays OFF)

1. New live DTO types for the real status in `Q/admin/types/repl/seed_subscription/` (files `live_status.rs`, `repository_row.rs`, `catalogue_row.rs` and the receipt/identity/destination helper types as the report's wire contract needs): the envelope `{subscriptions: [row...]}`, the row externally tagged at the point that generated it (`{0: RepositoryFields}` / `{1: CatalogueFields}`), repository keys 0-22, catalogue keys 0-13, identity keys 0=lineage_id 1=history_epoch, installation enum 0 ordinary 1 installing 2 complete, missing distinct from present nil, u64 positions exact, lineage `[u8;16]`. Keep the old `SeedRepositoryStatus` DTO and its named fixture unchanged (named-only compatibility).
2. The typed carrier: reply ID 8 in `ReplyTypeId`, the typed DTO variant, the decode (strict: wrong ID, ID 3, multiple/signed/string keys, bad variant, bad lineage length, trailing bytes are refused) and the named projection that reproduces the lane-C named bytes exactly (the named path of a typed reply is the existing named record; a named reply never produces a `TypedReply`).
3. The Rust client expected-slot reader: a helper next to the ID-4 and migration helpers (`R/client/api/replication_status_slot.rs` or the nearest existing pattern in `R/receipts/`): correlate the actual request op and alias with the returned slot and the decoded codec, require ID 8 and a single record for a numeric success, return the validated public named projection to generic callers afterwards; ordinary data, other ops, `list_subscriptions`, `{}` and the string `"0"` are not this slot.
4. Registry (you are the SOLE owner for this lane): `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, `ledger/shards/step_7.txt` (SeedRepositoryStatus STAYS pending: it leaves only when the producer and every reader are covered, lane S8b), `ledger/hooks.txt`, the scanner helper table, `V/{numeric_vectors.json,vector_tests.rs}`: add the new live types and the carrier variant; classify the old DTO as named-only and add the drift test that proves it is unreachable from the live roots including ID 8 (a new production edge to it must fail).
5. Oracles: exact named and numeric bytes for the empty envelope, a repository row (ordinary, installing, complete), a catalogue fallback row with a full receipt, nil versus omitted fields, the u64 overflow window (a position above i64::MAX), identity and gap fields; every strict negative of item 2; the expected-slot reader refuses a Direct numeric substitute and a wrong typed ID; mixed generic data in other aliases of the same batch is untouched.

## Hard constraints

- Writer OFF: no producer, server, shell, TypeScript or napi edit; no emission of ID 8 on any live path; numeric stays opt-in, the server keeps accepting both forms, named bytes unchanged, never retry a write because its reply failed to decode.
- No dependency or version change, no tag or release, no manifest edit. If the work needs one, say so in the report and stop that part.
- TypeScript generated tables: if the snapshot change alters them, say exactly which rows (the orchestrator regenerates them with the generator; you cannot run Node; do not hand-edit generated files).
- Layout: at most 1000 lines per file, at most 7 entries per folder (count yourself, untracked included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening. Queries are built with the query builder except the byte/serde oracles. No machine path in any file.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run, no git mutation. Re-read every changed file at the end for undefined names after edits, imports, privacy, unused items, module paths, `cfg(test)` gating, and for names lost while shortening files; check that every new file is wired into its `mod.rs`.

## Report (at most fifteen lines)

What changed (files, line counts) per item; each oracle and what breaks it; the exact snapshot rows changed and the expected TypeScript table delta; deviations with evidence; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done (the S8b scope) and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
