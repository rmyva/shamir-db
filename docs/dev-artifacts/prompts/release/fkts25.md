Lane of the field-id wire program (numeric FieldId/OpSlot/ScopeTable; the design docs/dev-artifacts/design/field-id-wire.md is the oracle, read section A and the sections your task names). THIS worktree is based on the integration head numeric-fk-int-2210, which compiles and passes fmt, clippy -D warnings --all-targets and the TypeScript typecheck. The last full local TS test run of this head (62 failed of 3145 tests, 26 of 211 files) is the evidence for your task; the last full GitHub CI run (on an older head) was red. Nothing can be executed locally (build/test commands are banned): you work from source, the design and the log excerpts in your brief.
OWNER DECISION: backward compatibility may be broken freely. The Rust numeric codec/DTOs (crates/query/shamir-query-types/src/wire/**, ops/**, read/**) are authoritative over the shared vector JSON and over the TS side; adapt BOTH implementation and tests; never weaken an assertion; never raise a timeout to hide a hang. Slot rules already decided: op slots are ZERO-BASED per body in declaration order, nested bodies number their own ops from 0 (child-local); BindingSlot is per-sub-batch zero-based in bind declaration order and a single for-each binding is slot 0; an alias that is itself a decimal number is refused at lowering with a typed error naming the alias.
FILE OWNERSHIP: the WRITE SET of your brief is the only thing you may edit; where it names rows of the shared vector JSON (crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json) or entries of docs/guide-docs/client-server-protocol-spec/wire-dictionary.json, only those rows/entries are yours. Everything else, including crates/client/shamir-client-ts/src/core/support/wire-dict/ids/generated/*.gen.ts unless your brief names it, is READ-ONLY. Other lanes run in parallel on disjoint write sets: if you need a change outside yours, say so in the final report instead of making it.
TIME BOX: about 45 minutes. Finish with the final message (changed files, what each proves, residual failures, owner questions).
LANE fkts25 - numeric dial bridge request lowering and the c4k subscription/BatchResponse adapters (tasks #2342, #2347).
WRITE SET: crates/client/shamir-client-ts/src/core/support/wire-dict/adapters/impl/c4d/bridge/** EXCEPT __tests__/bridge-reply.test.ts (lane fkts21's), src/core/support/wire-dict/adapters/impl/c4k/subscription/** (production and __tests__), src/core/support/wire-dict/adapters/__tests__/c4l/batch-response.test.ts and the BatchResponse adapter it tests (adapters/impl/c4l/**). Not yours: the generated tables (ids/generated/*.gen.ts), wire-dictionary.json, numeric_vectors.json rows (read-only here; if a row is wrong say which), every other file.
BACKGROUND: eight tests fail. (1) bridge-request.test.ts, 4 tests (an_insert_row_lowers_to_id_keyed_msgpack_matching_the_golden_vector, a_nested_data_row_lowers_to_the_address_golden_vector, an_executable_write_operand_rides_the_numeric_extension, a_field_ref_alone_stays_data_never_an_operand): `TypeError: Cannot read properties of undefined (reading 'variant')` - some object the bridge expects (a lowered op, a scope entry or a data row) is undefined: find the exact access with the code (src/core/support/wire-dict/adapters/impl/c4d/bridge/**) and decide whether the test fixture or the lowering is stale against the zero-based slot rules (see the context above) and the Rust goldens (crates/query/shamir-query-builder/tests and crates/query/shamir-query-types write-op tests). (2) subscription grant.test.ts, 2 tests: `SubscribeGrant must carry either sub or error` (grant_marker_decodes and the wider-unsigned-marker test): compare the TS grant reader with the Rust `SubscribeGrant`/grant_tests.rs goldens. (3) subscription data.test.ts "snapshot rows reuse 0/1 with version 0 (data_tests.rs)": expected `{entries:[{..}]}` got a bare object: the Rust data_tests.rs golden is authoritative for the row shape. (4) grant-slot.test.ts "a designated alias decodes its value slot through the grant reader": `QueryValue: an integer map key is not a QueryValue map key`: a numeric map key in a designated value slot; compare the grant reader with the Rust golden. (5) batch-response.test.ts "decodes the populated 33-byte golden...": expected `{ '1': { '0': 1 } }` but the decoder returns the LABEL `'data_flow'` for a numeric member (the Rust BatchResponse wire keeps the number; the label mapping belongs to the public projection, not to the codec): fix the adapter/test consistently with the Rust golden bytes.
TASK: for each test find the real cause, fix production and test so the Rust golden is matched exactly, never weaken an assertion.
MUST STAY GREEN (measured before/after): tsc --noEmit; everything under src/core/support/wire-dict/adapters and src/core/support/wire-dict/ids.
REPORT (12 lines): per test the cause and fix, production changes, what remains and why.
LOG EXCERPTS (failing tests of the integration head, local vitest run; first lines of each failure message):
### src/core/support/wire-dict/adapters/impl/c4d/bridge/__tests__/bridge-request.test.ts
- TEST:  numeric dial bridge: request lowering an_insert_row_lowers_to_id_keyed_msgpack_matching_the_golden_vector
    Cannot read properties of undefined (reading 'variant')
- TEST:  numeric dial bridge: request lowering a_nested_data_row_lowers_to_the_address_golden_vector
    Cannot read properties of undefined (reading 'variant')
- TEST:  numeric dial bridge: request lowering an_executable_write_operand_rides_the_numeric_extension
    Cannot read properties of undefined (reading 'variant')
- TEST:  numeric dial bridge: request lowering a_field_ref_alone_stays_data_never_an_operand
    Cannot read properties of undefined (reading 'variant')
### src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/grant.test.ts
- TEST:  subscription grant union (tags 9/10) grant_marker_decodes (grant_tests.rs)
    subscription grant: SubscribeGrant must carry either sub or error
- TEST:  subscription grant union (tags 9/10) accepts a wider unsigned marker (no shortest-form requirement)
    subscription grant: SubscribeGrant must carry either sub or error
### src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/data.test.ts
- TEST:  inner SubscriptionData union snapshot rows reuse 0/1 with version 0 (data_tests.rs)
    expected { Object (entries) } to deeply equal { entries: [ { …(2) } ] }
### src/core/support/wire-dict/adapters/impl/c4k/subscription/__tests__/grant-slot.test.ts
- TEST:  BatchResponse adapter hook (c4l) — the demux receive path a designated alias decodes its value slot through the grant reader
    QueryValue: an integer map key is not a QueryValue map key
### src/core/support/wire-dict/adapters/__tests__/c4l/batch-response.test.ts
- TEST:  BatchResponse adapter (round C4l) decodes the populated 33-byte golden and re-encodes it byte for byte
    expected { '1': { '0': 'data_flow' } } to deeply equal { '1': { '0': 1 } }

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
