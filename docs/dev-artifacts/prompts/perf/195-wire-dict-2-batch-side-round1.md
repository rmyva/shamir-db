# 195 — WIRE-DICT-2.2d BATCH-WRITE-SIDE, round 1: `ResourceRef` on the untagged derive and the grammar design of the hard types (task #2069, step 4 of the package 2 plan)

Strategy: one rush executor session on branch `wire-dict-2-batch` (forked from `wire-dict-2-read` at `56296215b`, which is the merge of the derive line and the gate line plus the pilot conversion and the untagged derive; CI-green). Siblings in OTHER worktrees, running at the same time: step 3 (`wire-dict-2-read`), step 5 (`wire-dict-2-admin`) and the gate rounds (`wire/tests/wire_dictionary/` is owned by another session). Do not edit anything the list below does not name.

## Why this step exists

Design `docs/dev-artifacts/design/wire-keyword-dictionary.md`, "Package 2 plan", parts G, H and I (I is binding). A wire type has a default-off thread-local wire flag: flag off is its own serde derive (the NAMED path, kept through `#[serde(remote = "Self")]`), flag on is the numeric path (`{variant_index: payload}`, a unit variant is a bare unsigned id, struct fields are numeric keys by declaration index). Step 2b built `#[derive(WireCodec)]` (crate `crates/query/shamir-wire-derive`) that generates both halves for an enum; the pilot conversion of `VisibilityState` and `VisibilityWait` is CI-green and is the TEMPLATE for this round. Read it first:

- the two enums: `crates/query/shamir-query-types/src/ops/batch/vis/visibility_state.rs` and `visibility_wait.rs`;
- their tests: `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/visibility_tests.rs`;
- the shared helper `wire/codec/tests/derive/typed_error_contract.rs` (`CASES`, `Expected`, `assert_cases`);
- the derive docs `crates/query/shamir-wire-derive/src/lib.rs` and its rejections in `analyze.rs`;
- `git show a144446d0 586ae951a` shows the whole pilot change including the two bookkeeping edits below.

## What must be true afterwards (acceptance, observed in CI, never run locally)

Two deliverables, in this order. Stop after the first if the second cannot start.

### Deliverable 1: `ResourceRef` on the derive (the template of the untagged conversions)

`ResourceRef` (`admin/access.rs`, an UNTAGGED enum with six variants). The derive supports untagged containers since commit `56296215b`: the numeric form is the same as for tagged enums (`{variant_index: payload}`, a bare unsigned id for a unit variant, struct fields by declaration index), so the wire decode never retries shapes; the named path stays serde's own untagged derive through `remote = "Self"`. The toy `crates/query/shamir-query-types/src/wire/codec/tests/derive/untagged_derive_tests.rs` is the TEMPLATE for the oracle (read it, and the pilot conversion `git show a144446d0 586ae951a`, first).

a. THE CODE. Replace `Serialize, Deserialize` in the derive list by `WireCodec`, add `remote = "Self"` as the first entry of the container `#[serde(...)]` (the `untagged` entry stays) and `#[wire_codec(crate = "crate")]`, import `crate::wire::codec::WireCodec` (remove the `serde` import if nothing else in the file uses it). Every other attribute stays; no variant, field, name or order changes: the declaration order IS the numbering. If the enum has a hand-written serde impl or an attribute the derive rejects (the message names enum, variant and attribute; a serde attribute on the field of a NEWTYPE variant is rejected by design), do NOT work around it: leave `ResourceRef` unconverted, restore it, and say why in the report. Never edit `crates/query/shamir-wire-derive`.
b. THE SNAPSHOT. In `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` add `{ "name": "remote", "value": "Self" }` as the FIRST entry of the container `serde` list of `ResourceRef` (the file's own layout: 4-space and 5-space indents, LF line endings, no other byte changes). CI fails with "snapshot missing [(remote, Self)]" if this is forgotten.
c. THE SHARD. Remove the line `ResourceRef` from `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/shards/step_4.txt` (LF endings; leave the other names).
d. THE TEST FILE `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/batch_side/resource_ref_tests.rs`, added as a `mod` line in `batch_side/mod.rs` (an empty file today). Content: a private plain-derive twin (`Serialize, Deserialize`, `#[serde(untagged)]`, same variant payload types); for EVERY variant the named bytes equal to the twin's, the numeric bytes `wire_encode(value)` equal to a hand-written hex constant derived from the declaration order (not from running the encoder), `wire_decode` of the constant equal to the value; the variant index table of all six variants with the variant name beside each; a decode error case for each of: an unknown variant id, a wrong payload type, two entries, trailing bytes, a positional array payload where a variant payload is a struct (hand-written, with the expected `StrictIdsError` variants; the shared helper `typed_error_contract::assert_cases` applies only when id 0 is a unit variant and id 1 a payload variant). If two variants share one named shape, the named round trip of the later one cannot be asserted (serde picks the first match): assert bytes equality with the twin and the numeric round trip for it, and say so in the report.

### Deliverable 2: the grammar design of the five hard step 4 types (a document, no code)

Write `docs/dev-artifacts/design/wire-dict-2-step-4-grammar.md`: for each of `BatchOp`, `QueryEntry`, `TableRef`, `TransactionInfo`, `InsertedRecord` (all in `crates/query/shamir-query-types/src/ops/` and `.../ops/batch/`; the snapshot `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` lists them as hand-written or flatten with a `reason`) record, with `file:line` evidence read from the code:

1. the CURRENT wire form on the named path (what a client sends today: keys, shapes, aliases, defaults) and every hand-written or derived impl that produces or consumes it (who calls `Serialize`/`Deserialize`, where the string-keyed `QueryValue` buffering happens for `BatchOp`);
2. the PROPOSED numeric form in the vocabulary of the design (`wire-keyword-dictionary.md`, "Package 2 plan" parts C, G, H, I and section 3): a struct is a numeric-key map by declaration index, an enum is `{variant_index: payload}` with a bare id for a unit variant, a flatten type needs an explicit form and the design must say what the merged keys become, string alias keys of `QueryEntry` stay strings, user record data (`InsertedRecord`, `QueryValue` payloads) is terminal and never indexed; write one worked byte example per type in hex, derived by hand, and say what a numeric decode rejects;
3. the way the type reaches the wire after the change: a `WireCodec` derive (untagged or tagged), an explicit mode-aware `Serialize`/`Deserialize` pair that dispatches on `is_wire_mode()` like the toy types in `wire/codec/tests/codec_toy_tests.rs`, or a helper; for `BatchOp` (93 variants, a hand-written serde impl that forwards the whole payload map) say whether the 93 variants can be a derive on a variant-per-op enum and what the hand-written decoder does today with the verb;
4. the order of conversion rounds for this step (at most five items per round, each round independently CI-verifiable, dependencies first), with the files each round would touch and the oracles it needs;
5. every point you could NOT verify in the code, listed as an open question with the file you would read next.

The document is design only: no production file changes beyond `ResourceRef`. It is short and exact (about 250 lines), each claim carries its evidence; a claim without evidence is marked unverified.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. Every cargo command goes through the machine-wide cargo FIFO exactly as the launch message shows.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory (an empty `crates/<group>/...` tree breaks the workspace for cargo). Write no machine path, user name or drive letter into any repository file.

The cargo FIFO is shared by all parallel sessions of the orchestrator; a wait without output is the queue, not a hang. Use LOCAL CLIPPY as your type-check loop, as often as you need, ALWAYS from inside your worktree directory: `cargo clippy -p shamir-query-types -p shamir-wire-derive --all-targets -j 1 -- -D warnings`, each time with its real exit code printed inside the same command (`; echo rc=$?`; a pipe to `tail` hides the code). Local clippy does NOT show code-generation-time errors (a recursion-limit E0275 appears only when the test target is built); CI is the compiler, so read the generated shape of every converted enum for that class of error yourself, in particular any enum with a field that reaches the same enum again. Do NOT start internal workers or sub-agents: earlier rounds of sibling tasks hit the 150 minute limit waiting on them. Do deliverable 1 completely (code, snapshot, shard, test, gates) before you start deliverable 2; write the report as soon as both are in.

## Gates after your LAST edit, each with its real exit code

`cargo fmt -p shamir-query-types` (check the rc; a file that does not parse is silently skipped), local clippy as above, the vis gate (`python -I <ORCH>/vis_widen_base.py <WORKTREE> HEAD`; `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository). `python -I scripts/ci/check_layout.py` reads only Git-listed files: the orchestrator stages everything before its own run; count the entries of every folder you added a file to yourself (7 at most) and say which new files layout could not see.

## Report (fourteen lines at most)

Deliverable 1: converted or not (the exact reason if not), the numeric bytes of its most complex variant in hex, the real gate outputs. Deliverable 2: the path of the document, per type the proposed form in one line, the proposed round order, the open questions. List every file you touched. A claim you did not observe is not a result.
