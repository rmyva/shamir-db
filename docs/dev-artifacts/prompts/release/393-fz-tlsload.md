# 393 - fuzz tail: four red hostile-input tests of the TLS certificate loader (task #2214)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fz-tlsload-2210`, based on `fuzz-tail-2210`. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## The CI result (fork PR 317, job `cargo test integration (ubuntu-latest)`)

The integration test binary `crates/server/shamir-server-security/tests/tls_load_hostile_tests.rs` (lane `fuzz-tlsload-2183`, task #2183) has four failing tests against current master:

1. `pseudo_random_cert_blobs_refuse_typed`: case `random-0` expected `TlsError::Build`, got `Io(Error { kind: InvalidData, message: "stream did not contain valid UTF-8" })` for a random non-UTF-8 blob (`e7e3a8ea...`), at line 230.
2. `every_proper_cert_prefix_refuses_typed`: case `prefix-500`: `hostile cert accepted` (a PEM certificate cut after 500 bytes is accepted by the loader), line 234; the other prefixes' failure is reported as `worker panicked before signalling`.
3. `single_byte_cert_replacements_refuse_or_stay_stable`: case `replace-0-ff` (first byte replaced by 0xff): expected a Build refusal or a stable Ok, got the same `Io(InvalidData, "stream did not contain valid UTF-8")`, line 269.
4. `red_oracle_unbounded_16mib_cert_read`: a red oracle kept red on purpose (a certificate file is read without a size bound).

The branch cannot land red.

## What to do

Read the test file, the TLS loading code in `crates/server/shamir-server-security/` (find the function the tests call: search the file for the imported loader, usually under `src/security/tls*` or the server's TLS config loader) and decide with evidence from the source for EACH test:

- **Real defect with a clear, minimal fix that does not change what a VALID PEM certificate loads to**: 1 and 3 look like one (a file that is not valid UTF-8 must surface as the typed build/refusal error of the loader, not as a raw I/O error of a UTF-8 read: read bytes, then parse, mapping every parse failure to the typed refusal); 2 looks like one (the PEM parser must refuse a certificate whose base64 body or END line is missing: require a complete BEGIN/END pair and a decodable body; check whether the lenient behavior comes from the parsing crate and, if so, add the completeness check around it without touching dependencies); 4 looks like one (bound the read: a certificate/key file larger than a documented generous cap, for example 1 MiB, is refused with the typed error before it is read into memory; take the cap from an existing tunable or constant if one exists, never invent a dependency).
- **Deliberate behavior**: rewrite the oracle as a characterization test with a short comment, keep the case and every other assertion, put the finding in the report for the owner.

## Constraints

No dependency or version change, no visibility widening beyond what the fix needs inside the crate, no `#[allow]`. `CLAUDE.md` rules: tests in `tests/` folders, terse comments, at most 1000 lines per file, at most 7 direct entries per folder. Re-read every changed file at the end for the class of error CI cannot show early (imports, privacy, unused items).

## Report (at most ten lines)

Per failing test: production fix (what, why safe) or characterization (why), the finding for the owner if any, exact files touched, crate to gate (`shamir-server-security`).

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
