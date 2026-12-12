# 421 - wire dictionary lane 1: expected-slot reader and changes-since reply ID 4 (tasks #2072 #2028)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `wn1-slot-reader-2210`, based on `origin/master` plus the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

The numeric wire dictionary integration landed on master (`88e993b9d`); the tracker text of its follow-up tasks was older than that landing. A research lane re-measured what is really left and wrote the lane plan: read `docs/dev-artifacts/reports/2026-12-10-wire-next.md` IN FULL first (it is in your worktree: the path key at the top of section 1 explains the abbreviations `Q`, `W`, `L`, `V`, `C`, `T`, `TWD`, `RC`, `S`, `DB`, `E`, `D`, `P`; section 2 lists the branches; section 4 holds decisions that bind you). Your lane is rank 1 of the table in section 3:

| **1. Expected-slot reader and changes-since ID 4** | `Q/read/{core/query_record.rs,receipts/,tests/core/query_record_unit_tests.rs}`, `Q/admin/types/changes_since_response/`, `DB/execute/admin_db/admin_retention.rs`, `RC/client/{api/request.rs,session/mux/export.rs}`, `RC/receipts/client_ops.rs`, corresponding Rust receipt/export tests; engine `query/batch/{exec/exec_scope.rs,runner/result_size.rs,runner/query_value_serializer.rs}` and family-local tests. **Sole owner** of `P/wire-dictionary.json` and `L/` if conversion changes their inventory. Start with reader/context and lossless family; gate new writes until peer readers support ID 4. Do not edit TS or claim TS sign-off in this lane. | Real export on numeric requires the right carrier, not a named Direct map; named export remains byte-identical. Actual changes producer → Rust reader retains high unsigned positions, actor/op and bin/array; no 512-byte flat accounting of arbitrarily large data; nested Batch/ForEach does not silently erase data. Numeric downgrade to an older reader is refused or emission stays off. | Yes for live activation; reader fixtures first. |

Deliver exactly that row: the exclusive write set (touch NOTHING outside it; other lanes own the other sets in parallel and shared fixtures, manifests, snapshots and docs belong to them or to the integrator), the CI acceptance column as the tests you write (each oracle must fail when the behavior it pins is broken; a test that cannot fail is not delivered), and the dual-server requirement of the last column.

## Hard constraints

- Numeric stays opt-in and the server keeps accepting BOTH the named and the numeric form; nothing here removes Named support, changes a default, or emits a new reply ID on a live path before readers exist (section 4 of the report). Never retry a write because its reply failed to decode.
- No dependency or version change (no crate, npm package, action, tool or image pin); no tag or release. Where the work seems to need one, say so in the report and stop that part.
- Do not edit the shared files owned by another lane (`P/wire-dictionary.json`, `L/`, `V/numeric_vectors.json`, `V/vector_tests.rs` unless your row names you their sole owner).
- Red oracles: if a test you port or write finds a real defect, fix it at the narrowest layer keeping the wire and disk formats compatible, or pin the current behavior as a characterization with a short comment and report the finding; never weaken an assertion.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates for `shamir-query-types shamir-client shamir-engine shamir-db`), no npm/tsc/vitest, no test run. For TypeScript read every changed file for strict-`tsc` rules (no implicit any, exact optional types, import paths) because nothing can check them here.

## Report (at most fifteen lines)

What changed (files, line counts); each CI oracle and what breaks it; deviations from the row with evidence; the findings for the owner; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
