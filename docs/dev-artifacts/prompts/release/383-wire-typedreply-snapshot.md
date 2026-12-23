# 383 - wire-dictionary snapshot: add the hand-written `TypedReplyDto` (task #2072)

Strategy: ONE executor, do the work yourself (do not start sub-agents, do not wait on anything). Own worktree and branch `wire-trdto-2210`, based on `wire-integ-2210`. The orchestrator gates, commits and pushes. Nothing may be built, tested or run (no cargo, no npm/tsc/vitest); allowed to RUN only the existing generators that write `crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generated/*.gen.ts` (find the command in `crates/client/shamir-client-ts/package.json` and the headers of `ids/generate-ids.ts` / `ids/generate-nested.ts`), and only if the TS tables really change.

## The CI failure (fork PR 310, job `cargo test lib (ubuntu-latest)`, the ONLY red test of 11960)

`wire::tests::wire_dictionary::scan::wire_dictionary_scan_snapshot_tests::snapshot_is_complete_no_silent_new_wire_type` (file `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/scan/parts/wire_dictionary_scan_snapshot_tests.rs:23`):

`new wire type TypedReplyDto reachable from the fixed roots ["DbRequest", "DbResponse"] but missing from wire-dictionary.json - add it or exclude it deliberately (found in this crate by the source scanner)`

## Facts

- `TypedReplyDto` is defined in `crates/query/shamir-query-types/src/read/receipts/typed_reply_dto.rs`: a plain Rust enum with three newtype variants `ExportStartReceipt(ExportStartReceipt)`, `ExportStatusReceipt(ExportStatusReceipt)`, `ExportCancelReceipt(ExportCancelReceipt)` and a HAND-WRITTEN `Serialize` (wire mode: a one-entry map `{reply_type_id: payload}`; named mode: the inner payload). It has a hand-written decode in `typed_reply_dto_decode.rs`. It is reachable via `QueryRecord::TypedReply` (`read/core/query_record.rs`).
- The snapshot is `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`, `types/<Name>` entries. The neighbour `QueryRecord` is the model for a hand-written enum entry (`impl: hand_written`, `verdict: named`, a `reason`, `variants` with `shape: newtype` and `fields` `0`). The three payload types are already `derived`/`indexed` entries (the previous CI round fixed them); do NOT change them.
- The checks live in `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/scan/parts/corpus_checks.rs` (`check_completeness`) and `scan/wire_dictionary_scan_tests.rs` (`check_hand_written_exist`, `check_all_types` in `scan/parts/type_checks.rs`) and the ledger under `ledger/` (`ledger_fixture_tests.rs`, `shards/step_7.txt`, `hooks.txt`, `wire_dictionary_ledger/` status files). Read them first and do not invent fields: the snapshot loader decides which keys exist.

## What to do

1. Add the `TypedReplyDto` entry to the snapshot, in the position the snapshot's own ordering rule dictates (`snapshot_order_pins_declaration_order_of_every_derived_wire_type` for derived types; for hand-written ones find where `QueryRecord` and its siblings sit and how the order is checked), spelled like `QueryRecord`: crate, path, kind enum, impl hand_written, verdict named, a short truthful `reason` (hand-written serde: numeric mode `{reply_type_id: payload}`, named mode the inner DTO projection; ids 0-2 supported, 3-7 deferred), variants in declaration order.
2. Classify it in the ledger exactly as the other named hand-written wire enums are classified (shard / hooks / status lists / terminal classification), so `ledger_report_shape_is_asserted_in_ci` and `scanner_hook_inventory_matches_exact_production_identities` stay green: a named snapshot type must be listed in exactly one conversion shard or terminal classification. The pending/hand-written counts that the ledger tests pin are DERIVED counts: recount them from the shard/status files and update only the derived pins, with the derivation in a short comment.
3. Check the other consumers of the snapshot that could change when a new named hand-written type appears: the Rust mirror tests that count snapshot types or hand-written entries, the TS drift tests (`ids/__tests__/ids-drift.test.ts` and friends read the same JSON; a `named` type should not enter the TS slice tables, verify by reading the generator's selection rule), the `status.rs` drift list. If a TS table or pinned count truly changes, regenerate with the existing generator and fix the pinned count from the regenerated tables, never copy a number.

## Constraints

No dependency or version change, no visibility widening, no `#[allow]`, no behavior change in production code. Files: at most 1000 lines per source file, at most 7 direct entries per folder (count untracked files). JSON validity matters: the loader parses the snapshot, one stray comma fails every wire-dictionary test. Re-read every changed file at the end.

## Report (at most ten lines)

What you added (snapshot entry, ledger classification, pins changed with the derivation), whether TS tables changed, exact files touched, anything uncertain.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
