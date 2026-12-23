# 405 - fuzz tail round 2: port what is still unlanded of `fuzz-index-2132` (task #2214, lane task #2132)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `ft2-index-2210`, based on `fuzz-tail-2210` (master plus the first fuzz-tail round). The orchestrator gates, commits and pushes. Nothing may be built or tested (no cargo, no npm).

## Situation

The branch `fuzz-index-2132` carries hostile-input tests written by a fuzz lane (task #2132). The automatic port (`git cherry` against master, commit by commit) FAILED with conflicts; most of the branch's content landed on master through other pull requests (same path, identical or evolved content), so a commit-by-commit port cannot work. Your job is the file-level port of what is still missing.

Read-only access to the branch content: `git show fuzz-index-2132:<path>` (printing to a file you create with the editor is fine; any git command that changes the index or working tree is not).

The files of the branch tip (relevant paths only), compared with `origin/master` and with this worktree:

- ABSENT in master: `crates/index/shamir-index-core/src/tests/hostile_input/meta_envelope_hostile_tests.rs`
- ABSENT in master: `crates/index/shamir-index-core/src/tests/hostile_input/mod.rs`
- DIFFERS from master: `crates/index/shamir-index-core/src/tests/mod.rs`
- ABSENT in master: `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/chunk_and_sidecar.rs`
- ABSENT in master: `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/manifest_and_version.rs`
- ABSENT in master: `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/mod.rs`
- ABSENT in master: `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/mutation_matrices.rs`
- ABSENT in master: `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/quant_and_extremes.rs`
- ABSENT in master: `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/roundtrip.rs`
- ABSENT in master: `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/support.rs`
- DIFFERS from master: `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/mod.rs`

## What to do

For every file above, in order:

1. **Absent in master**: the whole file is a candidate. Read it, check that every item it uses exists in THIS worktree with the same name, signature, visibility and error type (master moved on: the wire dictionary, the numeric codec, hardened decoders and several fuzz lanes landed since the branch was cut). Add the file, wire it into the parent `mod.rs` manifest, fix what no longer compiles by reading the current code. If the code under test does not exist on master any more (it lived only on a stacked base of the branch), do NOT port production code: name the file in the report as dropped and say why.
2. **Present in master with different content**: diff the branch version against this worktree's version (`git show fuzz-index-2132:<path>` vs the file). Decide with evidence which side is the superset: if master's file already covers the branch's cases (an evolved version of the same tests), keep master's file untouched and say so; if the branch has cases master lacks, add exactly those cases to master's file (adapted to the current API), never replace the file wholesale and never weaken a master assertion.
3. **Same content as master**: nothing to do (not listed).

## Red oracles and findings

Some ported tests are named `red_*` with the doc `RED ORACLE (suspected production defect, kept red on purpose)`. The branch cannot land red. For each: real defect with a clear, minimal fix that preserves the on-disk and wire format and does not change what a VALID input decodes to: fix the production code at the narrowest layer that owns the invariant and rename the oracle to a plain descriptive name; or deliberate behavior / an oracle that cannot hold without a format change (checksum-free, tag-less layouts; `MetaEnvelope::open` must stay tolerant of trailing bytes, strictness only through `open_exact`): rewrite it as a characterization test pinning the CURRENT behavior with a short comment, keep the case and every other assertion, and put the finding in the report for the owner; or a wrong oracle (the input does not exercise what it claims): fix the test and say so. Do not start the bincode-to-postcard work (an open owner decision): no format change, no new checksum or tag.

Since nothing can be run, reason about every expected outcome from the source: read the code path of each ported test to its end before keeping an assertion. A test whose outcome you cannot establish from the source is rewritten into the strongest assertion you CAN prove, and the report says so.

## Integration traps seen in round one (check each)

- A test binary holds ONE `#[global_allocator]`. If a crate already has a counting allocator, use or extend it additively; never add a second one.
- A new test file in a folder that already has 7 entries needs a topical subfolder (count untracked files too); at most 1000 lines per file.
- `pub(crate)` widening of a test module to share a helper trips the rust-guard visibility gate: move the helper instead.
- Imports at the top of the file, no local `use`; no inline `#[cfg(test)] mod`; `mod.rs` is a manifest only.
- TypeScript tests: follow the surrounding vitest style and path conventions; strict `tsc` rules (no implicit any, exact optional types) apply and cannot be checked here, so read each file for them.

## Constraints

No dependency or version change, no new `#[allow]`, no machine path in any file. Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items, module paths).

## Report (at most twelve lines)

Per file: ported / merged cases / kept master's / dropped (why); each red oracle and what you did; the findings for the owner; exact files touched; the crates to gate.

Crates to gate: shamir-index-core, shamir-vector.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
