# 350 - wire dictionary TS codec, round C4k remainder and correctness carry-forward (task #2030)

Strategy: one rush executor, own worktree and branch `wire-c4k-2209`, based on `wire-dict-2-integ` (tip 95550f7d1). This lane is the ONLY owner of the TypeScript codec write set and of the shared vectors; no other lane may touch them. The orchestrator gates, commits, pushes to the fork and reads CI.

## Why

C4j is on the integration branch; C4k has only the `FieldRuleDto` slice. The Rust follow-up goldens exist on the branch `wire-dict-4-oracle-c4k2b` (f1ec38025): read it with read-only git (`git show wire-dict-4-oracle-c4k2b:<path>`, `git diff wire-dict-2-integ...wire-dict-4-oracle-c4k2b --stat`) and consume what it already proves; do not write a second oracle. Two forward-parity defects are known: (a) master refuses duplicate `QueryValue` keys (`crates/foundation/shamir-types/src/types/value.rs` around lines 275 to 315 on `origin/master`) while the TS adapter `adapters/impl/c4j/query-value.ts` (around lines 132 to 163) and its test `__tests__/rounds/c4j/c4j-controls.test.ts` (around line 184) keep last-value-wins; (b) the generic `readValue` recursion on integration has no depth guard (`primitives/reader.ts` around lines 34 to 80 and 714 to 732), the fix of #2142 lives on another branch and must be carried forward, not re-derived.

TS-W below means `crates/client/shamir-client-ts/src/core/support/wire-dict/`; V means `crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/{numeric_vectors.json,vector_tests.rs}`.

## What to deliver

1. Admit `Select`, `ReadQuery`, `QueryRecord`, `QueryResult`, `AddSchemaRuleOp`, `CreateTableOp`, `SetTableSchemaOp`; close `create_cursor`, `cursor_page` and `record` only when the full reached shape is pinned by bytes. Owned files: `TS-W/c4k-seeds.ts`, `TS-W/ids/`, `TS-W/adapters/impl/c4k/`, `TS-W/root/{nested,payload,request,response}.ts`, the matching tests, and V.
2. Pin `Temporal`, default and skip hooks, data terminals and root depth, both full and minimal forms (the unadmitted hooks are recorded in `TS-W/ids/pinned-member-facts.ts` around lines 15 to 24).
3. Depth bound parity for Select (4 to 5): keep the bound DERIVED from the admitted TS graph, not copied from the Rust library default. A literal 4-to-5 edit of a test is not acceptable on its own: the graph calculation walks only the generated struct and enum tables while adapters spend depth at runtime. Add boundary tests (accept at the limit, refuse one past it) for recursive `Filter`, `SelectExpr`, and the Select path, plus the OLD path at its actual boundary.
4. Carry forward #2142: the generic `readValue` depth guard and its tests (`root/__tests__/root-skip-depth.test.ts` around lines 102 to 191 shows the shape of the existing tests). Find the commit with `git log --all --oneline -S"<symbol>"` and port it by hand; do not merge that branch.
5. Duplicate `QueryValue` keys: make the TS decode refuse them exactly as the Rust side does and update the c4j control that asserted last-value-wins to assert the refusal. Do not change the separate alias occurrence cap.
6. Every exclusion from a pin or an exhaustiveness test is enumerated by name in the test, never a silent skip.
7. Layout: at most 1000 lines per file, at most 7 direct entries per folder (count untracked files), one primary item per file, no inline test module in Rust, `mod.rs` re-exports only, no new `#[allow]`, no visibility widening.

## Not in scope

The network switch (client.ts, token http/ws, mux), push envelopes, numeric defaults, anything under `crates/net` or `crates/server`, the step 7 DTOs, and removal of the named decoder. Named mode stays the default and the numeric send stays opt-in.

## Acceptance (observable in CI)

Full-tier `ts unit` (vitest) green, the Rust vector oracle (`vector_tests.rs`) and layout green, exact Rust to TS bytes for every admitted form, typed rejects for each refused form, generator and mirror checks green.

## Report (at most twelve lines)

Forms admitted, tests added by file, the derived depth bound and how it was derived, the ported #2142 commit, line and entry counts of touched files and folders, every enumerated exclusion, what cannot be verified without CI.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
