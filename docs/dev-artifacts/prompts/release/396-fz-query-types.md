# 396 - fuzz tail: red hostile-input tests of `shamir-query-types` (task #2214)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-query-types-2210`, based on `fuzz-tail-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested (no cargo, no npm).

## The CI result (fork PR 317, job `cargo test lib (ubuntu-latest)`)

The hostile-input tests ported from the fuzz lanes fail against current master. Failing tests of `shamir-query-types`:

- `ops::batch::core::tests::preflight_hostile_tests::q302_nested_duplicate_alias_preflight_refuses_typed_buffers_and_collapses`
- `ops::batch::core::tests::preflight_hostile_tests::q302_red_oracle_trailing_bytes_must_be_refused`

Panic messages (file:line, text; several tests may share a message):

- `crates/query/shamir-query-types/src/ops/batch/core/tests/preflight_hostile_tests.rs:851` (ops::batch::core::tests::preflight_hostile_tests::q302_nested_duplicat): typed decode buffers the nested BatchOp into QueryValue and collapses the duplicates before the typed cap, so it must ACCEPT, got Syntax("duplicate map key: \"dup\""): case=q302_nested_dup_1001/typed offset=N/A byte=N/A input=84a26f70a765786563757465ad71756572795f76657273696f6e04a26462a178a5626174636882a26964c0a77175657269657381a373756281a5626174636882a26964c0a771756572696573de03e9a364757083a466726f6da174a673656c65637482a56974656d739181a474797065a3616c6ca864697374696e6374c2ad72 at /rustc/59807616e1fa2540724bfbac14d
- `crates/query/shamir-query-types/src/ops/batch/core/tests/preflight_hostile_tests.rs:932` (ops::batch::core::tests::preflight_hostile_tests::q302_red_oracle_trai): RED ORACLE (suspected production defect, kept red on purpose): unvalidated trailing bytes after a valid request must be refused (wire_preflight.rs:125-126); case=q302_trailing_bytes_red_oracle offset=N/A byte=N/A input=84a26f70a765786563757465ad71756572795f76657273696f6e04a26462a178a5626174636886a26964c0ad7472616e73616374696f6e616cc2a77175657269657382a2613083a466726f6da174a673656c65637482a56974656d739181a474797065a3616c6ca864697374696e6374c2ad72657475726e5f726573756c74c3 at /rustc/59807616e1fa2540724bfbac14d7976d7e

Some names carry `red_oracle` / `RED ORACLE` in the doc comment: the lane declared a suspected production defect and kept the test red on purpose. The branch cannot land red.

## What to do

Read each failing test, the production code it exercises and its neighbours in `shamir-query-types` (and `git log origin/master --oneline -- <dir>` for what already hardened it), then decide with evidence from the source for EACH failing test:

- **Real defect with a clear, minimal fix that preserves the on-disk and wire format and does not change what a VALID input decodes to**: fix the production code at the narrowest layer that owns the invariant and keep the oracle. Typical: refuse trailing bytes of a record whose decoder otherwise ignores them, bound an allocation or a depth before it happens, reject an input a reference implementation rejects.
- **Deliberate behavior or an oracle that cannot hold without a format change** (a checksum-free, tag-less layout where a proper prefix equals a complete legacy shape, a replaced byte of a well-formed field is another valid value, an accepted legacy tier): rewrite the oracle into a characterization test that pins the CURRENT behavior with a short comment naming why, drop the `red` wording from names and docs, keep the case and every other assertion (structurally invalid inputs must still be asserted as refused), and put the finding in the report for the owner. Never delete a case or weaken an assertion silently.
- **Wrong oracle** (the test's own input does not exercise what it claims, a wrong expectation about the documented behavior): fix the test and say so.

Do not start the bincode-to-postcard work (an open owner decision, `docs/dev-artifacts/design/bincode-to-postcard.md`): no format change, no new checksum or tag.

## Constraints

No dependency or version change, no visibility widening beyond what a fix needs inside the crate, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, `mod.rs` manifests only, imports at the top, terse comments, at most 1000 lines per file, at most 7 direct entries per folder (count untracked files). Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most twelve lines)

Per failing test: production fix (what, why safe) or characterization (why) or test fix; the findings for the owner; exact files touched; crate to gate (`shamir-query-types`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
