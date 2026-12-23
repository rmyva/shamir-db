# 442 - fixture lane A: REST named payload oracle and the bodyless HTTP client selector (tasks #2073 #2029)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fx-a-http-2210`, based on `land-bwo-2210` (upstream master plus the not yet landed wire batch) merged with the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-wire-close.md` (it is in your worktree): the path key at the top of section 1 explains the abbreviations `Q`, `W`, `WD`, `L`, `K`, `V`, `C`, `P`, `D`, `R`, `N`, `T`, `TW`, `DB`, `E`, `B`, `S`, `H`, `F`, `REST`, `SDK`; then section 2 (the Section-A table row "Dual native / REST", brief A) and section 3 row 2b (the bodyless HTTP selector). Your lane is rank 2 of section 4. The brief, verbatim from the report:

> **A - REST old named payload + bodyless client (#2073/#2029), now.** Own `E/token/http/numeric.rs`, `R/client/{session/token/http_client.rs,transport/token/http_conn.rs,transport/token/tests/head_tests.rs,session/token/tests/client_tests.rs}`. Use a named, frozen permitted Execute read (flattened op, nested filter, string alias/data); seed via builder, send as raw POST against real RestHandler. Assert typed row and fixed named record bytes; isolate variable time from the byte oracle. Numeric twin and fixed named denial controls. Wire existing per-request codec to GET (retain a named helper for existing callers); capture public GET headers and **actual Pong bytes** both ways, test stripped selector and a contradictory complete POST. Do not rewrite server selector or change legacy status-only ping semantics. Gate client/e2e in CI.

Exclusive write set: exactly the files named above (plus new files under the same folders if a file would pass 1000 lines or a folder 7 entries). No TypeScript, no server selector, no other crate.

## Hard constraints

- The default stays Named everywhere; the numeric selector is opt-in; a proxy that strips the selector changes only the default of an eligible bodyless request, never the codec of a complete POST. Never retry a write because its reply failed to decode.
- Never derive a historical expected byte string with the serializer under test: frozen bytes are literals captured from the named encoder path of the CURRENT master code, with their provenance in a comment.
- No dependency or version change, no tag or release, no manifest edit. If the work seems to need one, say so in the report and stop that part.
- Queries are built with the query builder, except the explicit byte/serde oracles.
- Layout: at most 1000 lines per file, at most 7 entries per folder (count yourself, untracked included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run. Re-read every changed file for imports, privacy, unused items, module paths, `cfg(test)` gating.

## Report (at most fifteen lines)

What changed (files, line counts); each oracle and what breaks it; fixture provenance; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; the CI targets that must run; what is NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
