# 438 - wire dictionary lane 7: TypeScript C4m, the batch request graph and the Execute/TxExecute roots (task #2030)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `wn7-ts-c4m-2210`, based on `land-bwo-2210` (upstream master plus the not yet landed wire batch: the Rust slot reader, the O8 operand codec, the subscription codecs, the TypeScript C4l adapters `wn2`). The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

The TypeScript numeric codec covers the C4k and C4l graphs. The research report `docs/dev-artifacts/reports/2026-12-10-wire-next.md` (read it IN FULL first; the path key at the top of section 1 explains `Q`, `W`, `L`, `V`, `C`, `T`, `TWD`, `RC`, `S`, `DB`, `E`, `D`, `P`) ends its section 3 with the serial follow-through, which is YOUR lane:

> after C4l and the pinned O8/receipt contracts, one TS owner closes C4m (`BatchOp`, `BatchRequest`, `QueryEntry`, `SubBatchOp`, `ForEachOp`, `DeliverMode`, `SubscribeOp`) and Execute/TxExecute using `C/roots_side/request_tests.rs:620,711`. Then adapt real builders at the inner network boundary; keep public shapes.

Section 1 (row #2030) explains what is still unsupported: the two request roots `execute` and `tx_execute` (and the response roots already done by C4l). Section 4 holds the decisions that bind you (named compatibility kept, readers first, no default flip, u64 exactness: safe integral numbers in the safe range, bigint above).

Your starting point is the committed TypeScript tree of C4l: read `crates/client/shamir-client-ts/src/core/support/wire-dict/` end to end (`ids/`, `root/`, `adapters/`, `primitives/`, `__tests__/`), the generator `ids/generate-ids.ts` with its two independent mirrors (`ids/adapter-mirror.ts` and `ids/__tests__/ids-drift.test.ts`) and `ids/pinned-member-facts.ts`, and the C4l tests as the template for every oracle you write (`__tests__/rounds/`). Find how an unsupported root or type is declared today (the unsupported list or the missing-adapter refusal) and shrink it only where the COMPLETE payload is proven by a Rust-derived oracle.

## Deliver

1. Adapters and root readers/writers for `BatchOp`, `BatchRequest`, `QueryEntry`, `SubBatchOp`, `ForEachOp`, `DeliverMode`, `SubscribeOp` and the roots `Execute` and `TxExecute` (request side), following the Rust declaration order and the snapshot (`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`; read it, never edit it).
2. Byte oracles in both directions taken from the Rust goldens (`crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/roots_side/request_tests.rs` around the lines 620 and 711, `.../write_ops/deliver_mode_tests.rs`, the batch and subscription goldens next to them): copy the exact bytes of the Rust golden, never hand-encode. Cover the populated and the empty cases, nested sub-batches and `ForEach` up to the depth boundary, every `DeliverMode` variant, a `SubscribeOp`, an unknown variant, a wrong slot, a trailing byte, an over-depth input. Each oracle must fail when the behavior it pins is broken.
3. The drift guards stay independent: if the generator, its mirror `adapter-mirror.ts` or `ids-drift.test.ts` needs a new pinned fact, change all three consistently and say so in the report. If the committed generated tables (`ids/generated/*.gen.ts`) must change, change the generator and describe the exact expected delta in the report: the orchestrator regenerates the outputs with the existing generator (you cannot run Node). Do not hand-edit generated files.
4. Keep every file under 1000 lines and every folder at seven entries (count the direct entries yourself, untracked included): new adapters go into new files and subfolders.

## Hard constraints

- Write set: `crates/client/shamir-client-ts/src/core/support/wire-dict/**` ONLY. No Rust edit, no `wire-dictionary.json`, no ledger, no `numeric_vectors.json`, no transport, no public builder change (another lane owns the Rust snapshot and ledger in parallel; the orchestrator reconciles generated output).
- Numeric stays opt-in; named stays decodable and encodable; nothing here changes a default or activates a transport.
- No dependency or version change (no npm package, action, tool or image pin); no tag or release. Where the work seems to need one, say so in the report and stop that part.
- If a test you write finds a real defect, fix it at the narrowest layer keeping the wire format, or pin the current behavior as a characterization with a short comment and report it; never weaken an assertion.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; reading files. NO cargo, no npm/tsc/vitest, no test run (the orchestrator runs the checks for `(TypeScript only)`). Read every changed TypeScript file for strict-`tsc` rules (no implicit any, exact optional property types, `noUncheckedIndexedAccess`, import paths with the extensions the neighbours use, no unused locals) and for undefined names after every shortening: a past lane lost declarations while shortening files.

## Report (at most fifteen lines)

What changed (files, line counts); each oracle and what breaks it; the exact expected delta of the generated tables (or "none"); deviations from this brief with evidence; findings for the owner; the exact `check_layout.py` exit code; what is NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
