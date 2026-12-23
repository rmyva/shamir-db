# 193 — WIRE-DICT-2.2c READ-SIDE, round 1: five tagged enums on the derive (task #2068, step 3 of the package 2 plan)

Strategy: one rush executor session on branch `wire-dict-2-read` (forked from the merge of the derive line `wire-dict-2-derive` and the gate line `wire-dict-2-gate`; CI-green). Siblings in OTHER worktrees, running at the same time: step 5 (`wire-dict-2-admin`, admin/DDL/replication types) and the gate rounds (`wire/tests/wire_dictionary/` is owned by another session). Do not edit anything the list below does not name.

## Why this step exists

Design `docs/dev-artifacts/design/wire-keyword-dictionary.md`, "Package 2 plan", parts G, H and I (I is binding). A wire type has a default-off thread-local wire flag: flag off is its own serde derive (the NAMED path, kept through `#[serde(remote = "Self")]`), flag on is the numeric path (`{variant_index: payload}`, a unit variant is a bare unsigned id, struct fields are numeric keys by declaration index). Step 2b built `#[derive(WireCodec)]` (crate `crates/query/shamir-wire-derive`) that generates both halves for an enum; the pilot conversion of `VisibilityState` and `VisibilityWait` is CI-green and is the TEMPLATE for this round. Read it first:

- the two enums: `crates/query/shamir-query-types/src/ops/batch/vis/visibility_state.rs` and `visibility_wait.rs`;
- their tests: `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/visibility_tests.rs`;
- the shared helper `wire/codec/tests/derive/typed_error_contract.rs` (`CASES`, `Expected`, `assert_cases`);
- the derive docs `crates/query/shamir-wire-derive/src/lib.rs` and its rejections in `analyze.rs`;
- `git show a144446d0 586ae951a` shows the whole pilot change including the two bookkeeping edits below.

## What must be true afterwards (acceptance, observed in CI, never run locally)

Convert these five enums, one at a time, in this order; each is a complete unit (code, snapshot, shard, test file):

1. `Pagination` (`read/clause/limit.rs`, internally tagged `mode`, `deny_unknown_fields`, a `Default` derive, a `RecordId` helper field, `QueryValue` fields).
2. `Temporal` (`read/clause/temporal.rs`, internally tagged `kind`, `rename_all`, `deny_unknown_fields`).
3. `ListOp` (`admin/types/ddl/list_ops.rs`, internally tagged `list`, `deny_unknown_fields`, renamed variants).
4. `SelectItem` (`read/core/select.rs`, internally tagged `type`).
5. `SelectExpr` (`read/core/select_expr.rs`, internally tagged `op`; it may contain `SelectExprValue`, an untagged enum that is converted in round 2, and other types that are not converted yet).

For EACH enum:

a. THE CODE. Replace `Serialize, Deserialize` in the derive list by `WireCodec`, add `remote = "Self"` as the first entry of the container `#[serde(...)]` and `#[wire_codec(crate = "crate")]`, and import `crate::wire::codec::WireCodec` (remove the `serde` import if nothing else uses it). Every other attribute stays exactly as it is. No variant, field, name or order changes: the declaration order IS the numbering. If the enum has a hand-written `impl Serialize` or `impl Deserialize`, or an attribute the derive rejects (the rejection message names enum, variant and attribute), do NOT work around it: leave that enum unconverted, restore it, and say why in the report (the orchestrator decides). Never edit `crates/query/shamir-wire-derive`.
b. THE SNAPSHOT. In `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` add `{ "name": "remote", "value": "Self" }` as the FIRST entry of the type's container `serde` list, in the file's own layout (4-space and 5-space indents, copy the neighbours, LF line endings, no other byte of the file changes). The pilot did the same for the two visibility enums (`git show 586ae951a`). CI fails with "snapshot missing [(remote, Self)]" if this is forgotten and with "unexpected" if anything else differs.
c. THE SHARD. Remove the type's line from `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_3.txt` (one name per line, LF endings). A converted type that stays listed is a CI failure ("stale pending entry").
d. THE TEST FILE `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/<snake_name>_tests.rs`, one per enum (`pagination_tests.rs`, `temporal_tests.rs`, `list_op_tests.rs`, `select_item_tests.rs`, `select_expr_tests.rs`), each added as a `mod` line in `read_side/mod.rs`. The folder then has exactly 7 entries (`mod.rs`, `visibility_tests.rs`, five new files): it must not grow further. Content, modelled on the pilot test:
   1. a PRIVATE plain-derive twin of the enum with the same serde attributes (`Serialize, Deserialize` derive only), and for every variant a case with: `rmp_serde::to_vec_named(value)` equal to `to_vec_named(twin)`, a decode of those named bytes back to the value, the numeric bytes `wire_encode(value)` equal to a hand-written hex constant, and `wire_decode` of that constant equal to the value. The numeric bytes are derived BY HAND from the declaration order and written as hex (a variant index byte, a map header, field ids by declaration index, values); never produced by running the encoder. Field ids count skipped fields: a field omitted by `skip_serializing_if` still consumes its index and the following fields keep theirs. At least one literal named-bytes constant per enum (a string-keyed map).
   2. every variant, including each optional field present and absent, and a boundary value for each integer field (`u64::MAX`, `0`) by round trip.
   3. the shared typed error contract where the enum has a unit variant at id 0 and a payload variant at id 1 (`typed_error_contract::assert_cases::<T>(name)`); where it does not, write the equivalent cases by hand with the same expected variants (`InvalidIdentifier`, `InvalidShape`, `MultipleEntries`, `Decode`, `PositionalStruct`), and say in a comment why the shared helper does not apply.
   4. `deny_unknown_fields` enums: one case with an unknown field id (a decode error); one positional array payload (`StrictIdsError::PositionalStruct`).
   5. a payload type that is NOT yet converted (for example a field of type `FilterValue`, `Filter` or an untagged enum) is a closed boundary: never build an oracle through it; use only variants and values whose payload is a scalar, a `String`, a `Vec` or `Option` of scalars, or an already converted type. Name in a comment each variant you left out and why. A nested type that still fails in the numeric path is a finding for the report, not a reason to change that type.
e. UNIT TESTS of helper behaviour that the enum owns (`validate`, defaults) already exist; do not touch them. Existing tests of the enum must keep passing unchanged: if one would fail because of the conversion, say so in the report.

## What this step does NOT do

No change of any type other than the five enums above (no field, no variant, no helper function, no visibility). No change to `crates/query/shamir-wire-derive`, to `wire/codec/{entry,strict_ids,indexed_keys,external_enum}.rs`, to anything under `wire/tests/wire_dictionary/` except the one shard file, to a server, client, napi or TypeScript file. `FilterValue`, `Filter`, `SelectExprValue`, `AggregateField`, `FnCall`, `GroupRef`, `NumDto` are NOT in this round.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

The cargo FIFO is shared by all parallel sessions of the orchestrator; a wait without output is the queue, not a hang. Use LOCAL CLIPPY as your type-check loop, as often as you need, ALWAYS from inside your worktree directory: `cargo clippy -p shamir-query-types -p shamir-wire-derive --all-targets -j 1 -- -D warnings`, each time with its real exit code printed inside the same command (`; echo rc=$?`; a pipe to `tail` hides the code). Local clippy does NOT show code-generation-time errors (a recursion-limit E0275 appears only when the test target is built); CI is the compiler, so read the generated shape of every converted enum for that class of error yourself, in particular any enum with a field that reaches the same enum again. Do NOT start internal workers or sub-agents: earlier rounds of sibling tasks hit the 150 minute limit waiting on them. Work the five enums strictly one after another and stop at the first one you cannot finish; write the report as soon as the gates are in.

## Gates after your LAST edit, each with its real exit code

`cargo fmt -p shamir-query-types` (check the rc; a file that does not parse is silently skipped), local clippy as above, the vis gate (`python -I <ORCH>/vis_widen_base.py <WORKTREE> HEAD`; `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository). `python -I scripts/ci/check_layout.py` reads only Git-listed files: the orchestrator stages everything before its own run; count the entries of every folder you added a file to yourself (7 at most) and say which new files layout could not see.

## Report (fourteen lines at most)

Per enum: converted or not, and if not the exact reason; the numeric bytes of its most complex variant in hex; any finding about a nested unconverted type; the real gate outputs. List every file you touched. A claim you did not observe is not a result.
