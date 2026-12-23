# 392 - fuzz tail: three red hostile-input tests of the admin shell (task #2214)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-shell-2210`, based on `fuzz-tail-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## The CI result (fork PR 317, job `cargo test integration (ubuntu-latest)`, binary `shamir-server::admin`)

Three tests of the ported lanes `fuzz-ktav-2177` and `fuzz-shellinput-2178` fail against current master:

1. `shell::connect::profile::hostile_tests::inflated_field_lengths_refuse_with_valid_control` (`crates/server/shamir-server/shell/connect/profile/hostile_tests.rs:302`): `inflated field must refuse`.
2. `shell::connect::profile::hostile_tests::empty_and_every_proper_prefix_refuse` (same file, `:184`): `prefix cut 36` (a proper prefix of the 36+ byte record decodes instead of being refused).
3. `shell::terminal::secret::hostile_input_tests::red_secret_too_long_then_next_line_from_shared_iterator` (`crates/server/shamir-server/shell/terminal/secret/hostile_input_tests.rs:124` and `:54`): `after SecretTooLong the next call must read only the next line`; the same case also exceeded the 2-second watchdog (the case name starts with `red_`: a suspected production defect kept red on purpose).

The branch cannot land red.

## What to do

Read the test files, the shell connect profile codec and the terminal secret reader (`crates/server/shamir-server/shell/connect/profile/`, `crates/server/shamir-server/shell/terminal/secret/`) and decide with evidence from the source for EACH test:

- **Real defect with a clear, minimal, format-preserving fix**: fix the production code and keep the oracle. Test 3 looks like one: after `SecretTooLong` the reader must consume the rest of the over-long line and no more, so the next call reads exactly the next line (and must not spin: look for the loop that makes the 2 s watchdog expire). Tests 1-2: if the profile record has a length prefix that the decoder trusts, bound it by the remaining input and refuse a truncated record; do NOT change the on-disk format of existing valid profiles.
- **Deliberate behavior or an unsatisfiable oracle** (a checksum-free fixed layout cannot refuse every proper prefix when a shorter record is itself a valid legacy shape): rewrite the oracle as a characterization test pinning the CURRENT behavior with a short comment naming why, keep the case, never weaken a remaining assertion, and put the finding in the report for the owner.

Do not start the bincode-to-postcard work (an open owner decision): no format change.

## Constraints

No dependency or version change, no visibility widening beyond what the fix needs inside the crate, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, terse comments, at most 1000 lines per file, at most 7 direct entries per folder. Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most ten lines)

Per failing test: production fix (what, why safe) or characterization (why), the finding for the owner if any, exact files touched, crate to gate (`shamir-server`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
