# 194 — WIRE-DICT-2.2e ADMIN-DDL-REPL types, round 1: five tagged enums on the derive (task #2070, step 5 of the package 2 plan)

Strategy: one rush executor session on branch `wire-dict-2-admin` (forked from `wire-dict-2-read`, which is the merge of the derive line `wire-dict-2-derive` and the gate line `wire-dict-2-gate` plus the pilot conversion and the untagged derive; CI-green). Siblings in OTHER worktrees, running at the same time: step 3 (`wire-dict-2-read`, read-side types) and the gate rounds (`wire/tests/wire_dictionary/` is owned by another session). Do not edit anything the list below does not name.

## Why this step exists

Design `docs/dev-artifacts/design/wire-keyword-dictionary.md`, "Package 2 plan", parts G, H and I (I is binding). A wire type has a default-off thread-local wire flag: flag off is its own serde derive (the NAMED path, kept through `#[serde(remote = "Self")]`), flag on is the numeric path (`{variant_index: payload}`, a unit variant is a bare unsigned id, struct fields are numeric keys by declaration index). Step 2b built `#[derive(WireCodec)]` (crate `crates/query/shamir-wire-derive`) that generates both halves for an enum; the pilot conversion of `VisibilityState` and `VisibilityWait` is CI-green and is the TEMPLATE for this round. Read it first:

- the two enums: `crates/query/shamir-query-types/src/ops/batch/vis/visibility_state.rs` and `visibility_wait.rs`;
- their tests: `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/visibility_tests.rs`;
- the shared helper `wire/codec/tests/derive/typed_error_contract.rs` (`CASES`, `Expected`, `assert_cases`);
- the derive docs `crates/query/shamir-wire-derive/src/lib.rs` and its rejections in `analyze.rs`;
- `git show a144446d0 586ae951a` shows the whole pilot change including the two bookkeeping edits below.

## What must be true afterwards (acceptance, observed in CI, never run locally)

Convert these five enums, one at a time, in this order; each is a complete unit (code, snapshot, shard, test file):

1. `ReplRequest` (`wire/repl.rs`, internally tagged `repl_op`, `rename_all`, struct variants with `default` and `skip_serializing_if` fields).
2. `ReplResponse` (`wire/repl.rs`, internally tagged `repl_kind`, `rename_all`, struct variants, a `with` helper field). Both live in one file: convert them in two separate steps and keep the file otherwise untouched.
3. `ActivityRow` (`admin/activity/activity_row.rs`, internally tagged `kind`, `rename_all`, four struct variants).
4. `SchemaMigrationAdminOp` (`admin/types/schema_migration/protocol/admin_op.rs`, ADJACENTLY tagged `operation` + `content = "payload"`, `rename_all`, three newtype variants).
5. `SchemaMigrationOp` (`admin/types/schema_migration/model/operation.rs`, adjacently tagged like the previous one, 19 newtype variants).

For EACH enum:

a. THE CODE. Replace `Serialize, Deserialize` in the derive list by `WireCodec`, add `remote = "Self"` as the first entry of the container `#[serde(...)]` and `#[wire_codec(crate = "crate")]`, and import `crate::wire::codec::WireCodec` (remove the `serde` import if nothing else uses it). Every other attribute stays exactly as it is. No variant, field, name or order changes: the declaration order IS the numbering. If the enum has a hand-written `impl Serialize` or `impl Deserialize`, or an attribute the derive rejects (the rejection message names enum, variant and attribute; a serde attribute on the field of a NEWTYPE variant is rejected by design), do NOT work around it: leave that enum unconverted, restore it, and say why in the report (the orchestrator decides). Never edit `crates/query/shamir-wire-derive`.
b. THE SNAPSHOT. In `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` add `{ "name": "remote", "value": "Self" }` as the FIRST entry of the type's container `serde` list, in the file's own layout (4-space and 5-space indents, copy the neighbours, LF line endings, no other byte of the file changes). The pilot did the same for the two visibility enums (`git show 586ae951a`). CI fails with "snapshot missing [(remote, Self)]" if this is forgotten and with "unexpected" if anything else differs.
c. THE SHARD. Remove the type's line from `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_5.txt` (one name per line, LF endings; the file lists other types of this step that this round does not touch: leave them). A converted type that stays listed is a CI failure ("stale pending entry").
d. THE TEST FILE `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/admin_side/<snake_name>_tests.rs`, one per enum (`repl_request_tests.rs`, `repl_response_tests.rs`, `activity_row_tests.rs`, `schema_migration_admin_op_tests.rs`, `schema_migration_op_tests.rs`), each added as a `mod` line in `admin_side/mod.rs` (an empty file today). The folder then has 6 entries and must not pass 7. Content, modelled on the pilot test:
   1. a PRIVATE plain-derive twin of the enum with the same serde attributes (`Serialize, Deserialize` derive only; it may reuse the public payload types), and for the variants listed below a case with: `rmp_serde::to_vec_named(value)` equal to `to_vec_named(twin)`, a decode of those named bytes back to the value, the numeric bytes `wire_encode(value)` equal to a hand-written hex constant, and `wire_decode` of that constant equal to the value. The numeric bytes are derived BY HAND from the declaration order and written as hex (a variant index byte, a map header, field ids by declaration index, values); never produced by running the encoder. Field ids count skipped fields: a field omitted by `skip_serializing_if` still consumes its index and the following fields keep theirs. At least one literal named-bytes constant per enum (a string-keyed map).
   2. internally tagged enums: every variant, with each optional field present and absent, and a boundary value for each integer field by round trip. Adjacently tagged enums with newtype payloads: for EVERY variant assert that `wire_encode(value)` starts with the map header `0x81` and the variant index byte, and that the rest equals the payload's own `wire_encode` (the payload types are tested by their own steps; here the new fact is the variant index, so a mis-numbered or reordered variant fails); and write the complete hex by hand for at least two variants with the simplest payload. For `SchemaMigrationOp` list all 19 variant indexes in one table in the test with the variant name beside each, taken from the declaration order.
   3. the shared typed error contract applies only to an enum with a unit variant at id 0 and a payload variant at id 1 (`typed_error_contract::assert_cases::<T>(name)`); these enums have no unit variants, so write the equivalent cases by hand with the same expected variants (`InvalidIdentifier` for an unknown id, a signed id and a string key; `InvalidShape` for an empty map, nil, a string and an array; `MultipleEntries` for two entries; `Decode` for a wrong payload type and for trailing bytes) and say in a comment why the shared helper does not apply.
   4. `deny_unknown_fields` payloads and positional arrays: one case per enum with a struct variant (a positional array payload must give `StrictIdsError::PositionalStruct`).
   5. a payload type that is NOT yet converted (an untagged enum, `QueryValue`-heavy types, `FilterValue`, `Filter`) is a closed boundary: never build a hex oracle through it; use only variants and values whose payload is a scalar, a `String`, a `Vec` or `Option` of scalars, or an already converted type. Name in a comment each variant you left out and why. A nested type that fails in the numeric path is a finding for the report, not a reason to change that type.
e. Existing tests of the enum must keep passing unchanged: if one would fail because of the conversion, say so in the report.

## What this step does NOT do

No change of any type other than the five enums above (no field, no variant, no helper function, no visibility). No change to `crates/query/shamir-wire-derive`, to `wire/codec/{entry,strict_ids,indexed_keys,external_enum}.rs`, to anything under `wire/tests/wire_dictionary/` except the one shard file, to a server, client, napi or TypeScript file. `FieldRuleDto`, `FieldRuleWire` (flatten), `ListActivityReq`, `ListShapeStatsReq`, `ResetShapeStatsReq`, `SecretString` and the `Cancel*Wire` helpers are NOT in this round.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

The cargo FIFO is shared by all parallel sessions of the orchestrator; a wait without output is the queue, not a hang. Use LOCAL CLIPPY as your type-check loop, as often as you need, ALWAYS from inside your worktree directory: `cargo clippy -p shamir-query-types -p shamir-wire-derive --all-targets -j 1 -- -D warnings`, each time with its real exit code printed inside the same command (`; echo rc=$?`; a pipe to `tail` hides the code). Local clippy does NOT show code-generation-time errors (a recursion-limit E0275 appears only when the test target is built); CI is the compiler, so read the generated shape of every converted enum for that class of error yourself, in particular any enum with a field that reaches the same enum again. Do NOT start internal workers or sub-agents: earlier rounds of sibling tasks hit the 150 minute limit waiting on them. Work the five enums strictly one after another and stop at the first one you cannot finish; write the report as soon as the gates are in.

## Gates after your LAST edit, each with its real exit code

`cargo fmt -p shamir-query-types` (check the rc; a file that does not parse is silently skipped), local clippy as above, the vis gate (`python -I <ORCH>/vis_widen_base.py <WORKTREE> HEAD`; `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository). `python -I scripts/ci/check_layout.py` reads only Git-listed files: the orchestrator stages everything before its own run; count the entries of every folder you added a file to yourself (7 at most) and say which new files layout could not see.

## Report (fourteen lines at most)

Per enum: converted or not, and if not the exact reason; the numeric bytes of its most complex variant in hex; any finding about a nested unconverted type; the real gate outputs. List every file you touched. A claim you did not observe is not a result.
