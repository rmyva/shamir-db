Lane of the field-id wire program (numeric FieldId/OpSlot/ScopeTable; the design docs/dev-artifacts/design/field-id-wire.md is the oracle, read section A and the sections your task names). THIS worktree is based on the integration head numeric-fk-int-2210, which compiles and passes fmt, clippy -D warnings --all-targets and the TypeScript typecheck. The last full local TS test run of this head (62 failed of 3145 tests, 26 of 211 files) is the evidence for your task; the last full GitHub CI run (on an older head) was red. Nothing can be executed locally (build/test commands are banned): you work from source, the design and the log excerpts in your brief.
OWNER DECISION: backward compatibility may be broken freely. The Rust numeric codec/DTOs (crates/query/shamir-query-types/src/wire/**, ops/**, read/**) are authoritative over the shared vector JSON and over the TS side; adapt BOTH implementation and tests; never weaken an assertion; never raise a timeout to hide a hang. Slot rules already decided: op slots are ZERO-BASED per body in declaration order, nested bodies number their own ops from 0 (child-local); BindingSlot is per-sub-batch zero-based in bind declaration order and a single for-each binding is slot 0; an alias that is itself a decimal number is refused at lowering with a typed error naming the alias.
FILE OWNERSHIP: the WRITE SET of your brief is the only thing you may edit; where it names rows of the shared vector JSON (crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json) or entries of docs/guide-docs/client-server-protocol-spec/wire-dictionary.json, only those rows/entries are yours. Everything else, including crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generated/*.gen.ts unless your brief names it, is READ-ONLY. Other lanes run in parallel on disjoint write sets: if you need a change outside yours, say so in the final report instead of making it.
TIME BOX: about 45 minutes. Finish with the final message (changed files, what each proves, residual failures, owner questions).
LANE fkts21 - QueryRecord numeric-row and WireFault fixtures in four TS test files (tasks #2341, #2342).
WRITE SET: crates/client/shamir-client-ts/src/core/receipts/** (tests; production there only for a proven defect), src/__tests__/connection/** (numeric-dial.test.ts and its helpers), src/core/support/wire-dict/adapters/impl/c4d/bridge/__tests__/bridge-reply.test.ts, src/core/support/wire-dict/adapters/__tests__/c4l/schema-migration-replies.test.ts. Not yours: every other file (bridge-request.test.ts, schema-migration/**, token/session code and the generated tables belong to other lanes).
BACKGROUND: a numeric `QueryRecord` row is a tagged envelope with an UNSIGNED tag (Direct / Inserted / typed-reply tags; Rust: crates/query/shamir-query-types/src/read/core/results/query_record.rs and its wire tests; TS adapter: src/core/support/wire-dict/adapters/impl/c4k/ query-record files). A `WireFault` is the message-less map `{0: code}` with a closed numeric code space (root/response.ts FAULT_CODE_LABELS = Rust WireFaultCode::label), and `TransactionInfo` carries `reason` / `abort_code` / `error` as numeric WireFault objects, never strings. The fixtures of these tests (hand-written row bytes, fake-server replies, TransactionInfo objects) still use the OLD named shapes, so the strict numeric decoders refuse them.
TASK: make the 11 listed tests green without weakening any assertion: rebuild the fixtures with the real numeric encoders or with the exact Rust golden bytes (prefer rows of the shared vector JSON crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json and the Rust golden tests next to the DTOs; a fixture that the production encoder can produce must be produced by it). The three receipts tests that TIME OUT (90 s) must be understood first: find what the client waits for (a reply the fake never sends, or a frame it cannot decode so it retries) and fix THAT cause; never raise a timeout. If a test reveals a PRODUCTION defect (the decoder is wrong against the Rust golden), fix the production code in your write set and say so in the report; if the fix belongs outside your write set, report it instead.
MUST STAY GREEN (measured before/after): tsc --noEmit; every currently passing test under src/core/receipts, src/__tests__/connection, src/core/support/wire-dict/adapters.
REPORT (12 lines): per test root cause and fix, production changes (if any), what remains and why.
LOG EXCERPTS (failing tests of the integration head, local vitest run; first lines of each failure message):
### src/core/receipts/__tests__/receipts.test.ts
- TEST:  implicit batch receipts (VIS-5b) extracts one visible and one pending receipt with their own repos
    Test timed out in 90000ms.
    If this is a long-running test, pass a timeout value as the last argument or configure it globally with "testTimeout".
- TEST:  implicit batch receipts (VIS-5b) rejects malformed receipt metadata 2
    TransactionInfo reason requires a WireFault object
- TEST:  implicit batch receipts (VIS-5b) surfaces nested sub-batch and for-each receipts with path aliases and no repo
    Test timed out in 90000ms.
    If this is a long-running test, pass a timeout value as the last argument or configure it globally with "testTimeout".
- TEST:  implicit batch receipts (VIS-5b) maps the fail-closed Bounded rejection to its typed error without retrying
    WireFault refuses the unknown member "message"
- TEST:  implicit batch receipts (VIS-5b) nested receipts accept decimal-string positions above 2^53 and i64::MAX
    Test timed out in 90000ms.
    If this is a long-running test, pass a timeout value as the last argument or configure it globally with "testTimeout".
- TEST:  typed changesSince (VIS-5b) decodes a pre-VIS-4c payload without visible_through as null
    QueryRecord: numeric row envelope requires an unsigned tag
- TEST:  typed changesSince (VIS-5b) number cursors below 2^53 keep compiling and travelling
    QueryRecord: numeric row envelope requires an unsigned tag
### src/__tests__/connection/numeric-dial.test.ts
- TEST:  numeric request discriminator rule (Rust BatchOp::deserialize) a_builder_filter_encodes_the_numeric_filter_frame
    no frame was sent (frames seen: 0)
- TEST:  numeric request discriminator rule (Rust BatchOp::deserialize) a_records_row_is_projected_to_the_user_fields
    QueryRecord: numeric row envelope requires an unsigned tag
### src/core/support/wire-dict/adapters/impl/c4d/bridge/__tests__/bridge-reply.test.ts
- TEST:  numeric dial bridge: reply projection records_and_value_project_to_public_data
    QueryRecord: numeric row envelope requires an unsigned tag
- TEST:  numeric dial bridge: reply projection a_user_field_named_entries_and_types_bin_nil_and_big_survive
    QueryRecord: numeric row envelope requires an unsigned tag
### src/core/support/wire-dict/adapters/__tests__/c4l/schema-migration-replies.test.ts
- TEST:  schema-migration reply consumer matrix (named vs typed, brief G) status: the typed numeric record decodes to the same public result as the named projection
    QueryRecord: numeric row envelope requires an unsigned tag
- TEST:  schema-migration reply consumer matrix (named vs typed, brief G) plan: identical public results, the warning string pinned, checksum binary named vs numeric array
    QueryRecord: numeric row envelope requires an unsigned tag
- TEST:  schema-migration reply consumer matrix (named vs typed, brief G) apply: identical public results including the bin vs array checksum
    QueryRecord: numeric row envelope requires an unsigned tag
- TEST:  schema-migration reply consumer matrix (named vs typed, brief G) requireTyped: a Direct numeric-slot substitute fails on every reader
    QueryRecord: numeric row envelope requires an unsigned tag

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
