# 305 - WIRE-DICT-4 Rust oracle round for C4k-2b: exact goldens for ReadQuery, QueryRecord, QueryResult and the roots create_cursor, cursor_page, record (task #2169, part of #2030)

Strategy: ONE rush executor session `wire-dict-4-oracle-c4k2b-1` on branch `wire-dict-4-oracle-c4k2b` (worktree `wire-dict-4-oracle-c4k2b`), base = branch `wire-dict-4-oracle-c4k2` at `12b19fcd4` (round 1 of C4k-2: the three DDL ops `CreateTableOp`, `AddSchemaRuleOp`, `SetTableSchemaOp`, already built and green in the fork CI). RUST TESTS ONLY, in the crate `shamir-query-types`. Sibling lanes in other worktrees (do not touch their scopes): the persisted-format and parser hostile-input lanes (`shamir-sync`, `shamir-engine-repo`, `shamir-vector`, `shamir-server-security`, `shamir-index-core`, `shamir-index`, `shamir-client`, `shamir-connect`, `shamir-types`, `shamir-funclib`, `shamir-engine-validator`, `shamir-transport-ws`) and the query-types preflight lane (`fuzz-preflight-2166`, folder `ops/batch/req`, do NOT touch). No TypeScript lane runs now: the TypeScript round C4l starts AFTER this round and consumes your goldens.

## Why this round exists

The fail-closed selection rule of the numeric-wire program: a type joins the TypeScript slice only if its numeric bytes are pinned by exact golden literals checked against the REAL Rust encoder and decoder. Round 1 pinned the three DDL ops. The types and roots named in the title still have none, or only typed-error cases without exact bytes. Your job is to produce those goldens, as converted-oracle tests in the style of the existing ones (the round-1 files under `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/ddl_ops_side/` are your STYLE reference: read `create_table_op_tests.rs` and `add_schema_rule_op_tests.rs` first), and to report them so that the TypeScript round can copy the hex.

## Lessons of round 1 (CI results of the first run)

(a) The hand-derived hex literals of round 1 all matched the real encoder: derive every literal from the encoder rules and the existing goldens and recount it, that works. (b) A top-level positional array where an id-keyed struct map is expected is refused with `StrictIdsError::PositionalStruct`, NOT `InvalidShape`: assert `matches!(error, StrictIdsError::PositionalStruct)` (import `crate::wire::codec::StrictIdsError`), and use `typed_error_contract::matches(&error, Expected::Decode)` plus the exact serde message (`invalid value: integer `N`, expected field index 0 <= i < K`) for an unknown numeric member id. (c) Before you pin ANY error variant, read the decoder path that produces it (`strict_ids.rs`, `entry.rs`) and the existing oracle that pins the same class for a sibling type.

## Step 0, verify the prerequisites against the TREE before you write a byte

For each type and root, open it and its existing oracle (if any) under `crates/query/shamir-query-types/src/wire/codec/tests/` (find them with grep), and write in your report one line per item: "exists / missing" with file and line. Do not trust any line number in this brief. Read the existing oracle files of the previous rounds (`pagination_tests.rs`, `select_item_tests.rs`, `field_rule_tests.rs`, the `execute_oracle_tests.rs` roots) first: the new goldens copy their STYLE, helper functions and twin technique (exact numeric bytes AND exact named bytes for the same value).

## What to build, in this order (each item independent; skip an item you cannot finish and say why)

1. `ReadQuery` and `QueryRecord`: exact numeric and named bytes for the smallest value and for a value with every optional member present (filters, projection, ordering, pagination, each as the existing goldens pin them: reuse the already pinned member types by composing them); reject cases the code actually has (unknown member, positional payload). Name every `QueryValue` slot encoding you pin.
2. `QueryResult` (response side): exact numeric and named bytes for an empty result, a result with rows, and each other shape the type has; state which decoder (named or numeric response decoder) each golden goes through.
3. Roots `create_cursor`, `cursor_page`, `record`: exact bytes of the root envelope for each, request and response where both exist, through the same root decoders the existing `execute`/`tx_execute` oracles use; reject cases (unknown root tag, wrong member count).
4. INVESTIGATION ONLY, no code: for each type above, does a custom (de)serialiser exist whose behavior the TypeScript codec cannot derive from the dictionary alone (a hand-written `Deserialize`, an `untagged` or `flatten` form)? List them with file and line so the TypeScript round can mark them as manual forms.

## Acceptance (observed in CI, never run locally)

The new tests compile under `cargo clippy -p shamir-query-types --all-targets -- -D warnings` and are intended to pass in the fork CI lib job of `shamir-query-types`. You CANNOT run them: derive every hex literal by hand from the encoder rules and the existing goldens, and recount each one (state the byte count of every literal and how you recounted it). The orchestrator runs CI and fixes a wrong literal from the failing output: put the member names next to each literal in comments (short) so a reader can see which bytes belong to which member.

## Layout (binding)

At most 7 direct entries per folder and 1000 lines per file. Count the folders first: some oracle folders are already at 7 entries (the round-1 folder `ddl_ops_side` is yours to extend only if it has room: otherwise add a NEW topical sibling folder with a `mod.rs` manifest). A new file goes into a folder with room or into a new topical subfolder with a `mod.rs` manifest (re-exports only). No inline `#[cfg(test)] mod`, no local `use`, one primary item per file, no new `#[allow]`, no visibility widening of an existing item. `scripts/ci/check_layout.py` ignores untracked files: list the untracked files you added.

## Out of scope, do NOT touch

Production code of any crate, `numeric_vectors.json` and `vector_tests.rs` (the TypeScript round adds vectors, a change there would break the pinned TypeScript totals), the wire dictionary snapshot, TypeScript files, CI workflows and the selector, versions and dependencies, the round-1 test files of the three DDL ops, the types of rounds C4l-C4m beyond the ones named above, `Select` (blocked on the depth budget).

## Report additions (on top of the generic report rules below)

FIRST LINE: whether any worker or sub-agent ran a build, a test or any project code (it must not). Then: the Step 0 table (type, exists/missing, file:line); per built item done or not (reason); for every golden the hex, its byte count and the recount method; the item 4 findings; the direct-entry count of every folder you added a file to. Time bound: one run; start with item 1 as soon as Step 0 is written, reading for more than a quarter of the run before the first edit is the failure mode of earlier rounds.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/shamir-db/` tree breaks the workspace for cargo). At most 1000 lines per source file, at most 7 entries per folder, one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Comments in code are as short as possible. No machine path, drive letter, user name or temp folder in any repository file.

## Gates after your LAST edit, each with its real exit code, in this order

`cd <WORKTREE> && ` then `cargo fmt -p shamir-query-types` (write; check the rc: a file that does not parse is silently skipped) and ONE `cargo clippy -p shamir-query-types --all-targets -j 1 -- -D warnings`, `python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> 12b19fcd4`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed (file and line), the real gate outputs, what is NOT done and why. A claim you did not observe is not a result. Anything you believe needs a build or a test run: say so here, do not run it.
