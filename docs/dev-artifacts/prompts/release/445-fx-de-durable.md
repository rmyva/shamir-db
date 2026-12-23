# 445 - fixture lanes D and E: migration journal and rule catalogue compatibility with frozen pre-conversion bytes (task #2073)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `fx-de-durable-2210`, based on `land-bwo-2210` (upstream master plus the not yet landed wire batch) merged with the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Read IN FULL first: `docs/dev-artifacts/reports/2026-12-13-wire-close.md` (in your worktree): the path key at the top of section 1 explains the abbreviations `Q`, `W`, `WD`, `L`, `K`, `V`, `C`, `P`, `D`, `R`, `N`, `T`, `TW`, `DB`, `E`, `B`, `S`, `H`, `F`, `REST`, `SDK`; then section 2 (the Section-A table row "Persistence: migration journal and catalogue", briefs D and E). Your lane is rank 3 of section 4: two independent fixtures with disjoint files, both durable-format guards that must keep reading what the pre-conversion writer produced. The briefs, verbatim from the report:

> **D - migration journal compatibility (#2073), now.** Own `DB/tests/ddl_contracts/schema_migrations/journal/journal_tests.rs` only. Freeze pre-conversion named Started event Bin with an actual migration body, identifiers, checksum, actor, epoch and envelope consistent with the routed key; isolate clock/generated identity by using a fixed historic row, not self-comparison. Use the raw fixture seams at `DB/tests/ddl_contracts/schema_migrations/helpers.rs:62-98,149-197,315-335`. Reopen/read history, assert semantics and exact event bytes on re-encode; wrong route/trailing bytes must fail. Do not edit the journal, plan/apply/status implementation, or invent a disk format. Gate db.

> **E - rule catalogue compatibility (#2073), now.** Own `crates/engine/shamir-db/tests/schema_ddl/basics/declarative_schema_ddl_e2e.rs` only. Install independently pinned legacy logical catalogue row/field bytes with a known interner mapping, flat constraints, typed expression default and omission of false flags. Read after reopen via schema getter and enforce the rule; compare the actual writer's stored rule projection to the old fixture, not physical DB pages or a second DTO made by today's serializer. A dropped expression, swapped path ID or numeric protocol key must fail. No format-stamp/schema/manifest edits. Gate db.

Exclusive write set: exactly the two files named (plus new files in the same folders when a file would pass 1000 lines or a folder 7 entries). Another lane converts the migration REPLY family in parallel; you must not depend on it and must not touch its files (receipts, ledger, snapshot, vectors, `schema_migration` plan/apply/status producers).

## Hard constraints

- Do not edit the journal, the catalogue writers/readers, any production code, any format stamp or manifest. Do not invent a disk format: freeze what the CURRENT writer produced (measured from the current master code path) as literals with provenance in a comment; never derive an expected byte string with a new serializer under test.
- No dependency or version change, no tag or release. Queries are built with the query builder, except the byte/serde oracles.
- Layout: at most 1000 lines per file, at most 7 entries per folder (count yourself, untracked included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates), no npm, no test run. Re-read every changed file for imports, privacy, unused items, module paths, `cfg(test)` gating.

## Report (at most fifteen lines)

What changed (files, line counts) for D and for E; each oracle and what breaks it; fixture provenance; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
