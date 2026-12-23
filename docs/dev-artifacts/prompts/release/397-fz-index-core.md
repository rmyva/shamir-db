# 397 - fuzz tail: red hostile-input tests of `shamir-index-core` (task #2214)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-index-core-2210`, based on `fuzz-tail-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested (no cargo, no npm).

## The CI result (fork PR 317, job `cargo test lib (ubuntu-latest)`)

The hostile-input tests ported from the fuzz lanes fail against current master. Failing tests of `shamir-index-core`:

- `tests::hostile_input::persistence_hostile_tests::lifecycle_state_loss_on_state_truncation_red_oracle`
- `tests::hostile_input::persistence_hostile_tests::persisted_envelope_trailing_bytes_red_oracle`
- `tests::hostile_input::persistence_hostile_tests::pre_state_stray_first_state_byte_red_oracle`
- `tests::hostile_input::tombstone_hostile_tests::rename_tombstone_trailing_bytes_red_oracle`

Panic messages (file:line, text; several tests may share a message):

- `crates/index/shamir-index-core/src/tests/hostile_input/persistence_hostile_tests.rs:574` (tests::hostile_input::persistence_hostile_tests::lifecycle_state_loss_): lifecycle-state-loss red oracle: truncation at the state-field start must refuse or preserve the original state; observed mismatches: ["state=Building decoded_state=Ready truncated_len=136 truncated_hex=53 44 42 32 01 00 86 9b d0 dd 5d c7 ef 18 48 00 00 00 01 00 00 00 00 00 00 00 47 00 00 00 10 00 00 00 00 00 00 00 68 6f 73 74 69 6c 65 5f 73 65 65 64 5f 69 64 78 c6 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00 03 00 00 00 03 00 00 00 01 00 00 00 00 00 00 00 40 00 00 00 10 00 00 00 78 40 d0 dd 5d c7 ef 18 1a 00 00 00
- `crates/index/shamir-index-core/src/tests/hostile_input/persistence_hostile_tests.rs:493` (tests::hostile_input::persistence_hostile_tests::persisted_envelope_tr): persisted envelope trailing bytes must be a typed refusal: decode; input len 141 hex[<=128]: 53 44 42 32 01 00 1b 54 4b e5 5d c7 ef 18 48 00 00 00 01 00 00 00 00 00 00 00 47 00 00 00 10 00 00 00 00 00 00 00 68 6f 73 74 69 6c 65 5f 73 65 65 64 5f 69 64 78 c6 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00 03 00 00 00 03 00 00 00 01 00 00 00 00 00 00 00 40 00 00 00 10 00 00 00 bd a9 47 e5 5d c7 ef 18 1a 00 00 00 00 00 00 00 01 81 b3 76 65 63 74 6f 72 5f 71 75 61 6e 74 69 7a 61 ... (141 total) at /rustc/59807616e1fa25407
- `crates/index/shamir-index-core/src/tests/hostile_input/persistence_hostile_tests.rs:520` (tests::hostile_input::persistence_hostile_tests::pre_state_stray_first): pre-state-stray-byte: v1 seed truncated at parsed state start +1 (first stray state byte) must be a typed Internal refusal; prefix_len=137 hex=53 44 42 32 01 00 2d 89 09 e6 5d c7 ef 18 48 00 00 00 01 00 00 00 00 00 00 00 47 00 00 00 10 00 00 00 00 00 00 00 68 6f 73 74 69 6c 65 5f 73 65 65 64 5f 69 64 78 c6 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00 03 00 00 00 03 00 00 00 01 00 00 00 00 00 00 00 40 00 00 00 10 00 00 00 0f 7c 06 e6 5d c7 ef 18 1a 00 00 00 00 00 00 00 01 81 b3 76 65 63 74 6f 72 5f 71 75 61 6e 74 69
- `crates/index/shamir-index-core/src/tests/hostile_input/tombstone_hostile_tests.rs:285` (tests::hostile_input::tombstone_hostile_tests::rename_tombstone_traili): rename trailing bytes must refuse: decode; input len 58 hex[<=128]: 01 00 00 00 00 00 00 00 09 00 00 00 08 00 00 00 00 00 00 00 6f 6c 64 5f 6e 61 6d 65 08 00 00 00 00 00 00 00 6e 65 77 5f 6e 61 6d 65 01 04 00 00 00 00 00 00 00 6f 70 2d 32 ff at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library/std/src/panicking.rs:689:5

Some names carry `red_oracle` / `RED ORACLE` in the doc comment: the lane declared a suspected production defect and kept the test red on purpose. The branch cannot land red.

## What to do

Read each failing test, the production code it exercises and its neighbours in `shamir-index-core` (and `git log origin/master --oneline -- <dir>` for what already hardened it), then decide with evidence from the source for EACH failing test:

- **Real defect with a clear, minimal fix that preserves the on-disk and wire format and does not change what a VALID input decodes to**: fix the production code at the narrowest layer that owns the invariant and keep the oracle. Typical: refuse trailing bytes of a record whose decoder otherwise ignores them, bound an allocation or a depth before it happens, reject an input a reference implementation rejects.
- **Deliberate behavior or an oracle that cannot hold without a format change** (a checksum-free, tag-less layout where a proper prefix equals a complete legacy shape, a replaced byte of a well-formed field is another valid value, an accepted legacy tier): rewrite the oracle into a characterization test that pins the CURRENT behavior with a short comment naming why, drop the `red` wording from names and docs, keep the case and every other assertion (structurally invalid inputs must still be asserted as refused), and put the finding in the report for the owner. Never delete a case or weaken an assertion silently.
- **Wrong oracle** (the test's own input does not exercise what it claims, a wrong expectation about the documented behavior): fix the test and say so.

Do not start the bincode-to-postcard work (an open owner decision, `docs/dev-artifacts/design/bincode-to-postcard.md`): no format change, no new checksum or tag.

## Constraints

No dependency or version change, no visibility widening beyond what a fix needs inside the crate, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, `mod.rs` manifests only, imports at the top, terse comments, at most 1000 lines per file, at most 7 direct entries per folder (count untracked files). Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most twelve lines)

Per failing test: production fix (what, why safe) or characterization (why) or test fix; the findings for the owner; exact files touched; crate to gate (`shamir-index-core`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
