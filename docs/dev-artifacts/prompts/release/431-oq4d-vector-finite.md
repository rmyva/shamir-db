# 431 - finite vector bodies at snapshot load and at upsert (fuzz finding 4d)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `oq4d-vector-finite-2210`, based on `fuzz-tail2-2210` (master plus both fuzz-tail rounds) plus the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

A research lane settled this question with ONE decision and the exact lane scope: read `docs/dev-artifacts/reports/2026-12-10-open-questions.md` in your worktree for the section named below (and its evidence lines) before you start. The section is quoted here for convenience; the report file is the authority for citations.

## 4d. Snapshot vector bodies (from section 4 of the report)

| **d. Snapshot vector bodies** | **DO.** Require finite persisted f32 coordinates; quantizer validation is not body validation. Load checks vector length, then installs the vectors. A successful sidecar decode is observed in the characterization; its full-load probe with empty graph sections accepts either outcome, so it is not proof of successful end-to-end reload. | `crates/index/shamir-vector/src/snapshot/load.rs:117–135,363–383`; `crates/index/shamir-vector/src/quant/quant_meta.rs:67–68`; ref `fuzz-tail2-2210`, `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/quant_and_extremes.rs:29–64,165–201`. |

- **d — Snapshot admission and its producer.** In `crates/index/shamir-vector/src/snapshot/load.rs` check every sidecar f32 coordinate after metadata integrity/shape validation and before graph load or adapter publication; refuse as `SnapshotError::Corrupt` with a specific non-finite-body reason. At `crates/index/shamir-vector/src/hnsw_adapter/vector_impl.rs:14–22,227` refuse non-finite single/batch upserts before mutation (including delta replay through the adapter); do not allow the writer to publish an unreadable snapshot. The writer collects these bodies at `crates/index/shamir-vector/src/snapshot/codec.rs:479,508`. In `crates/index/shamir-vector/src/snapshot/tests/integrity_tests.rs`, start with a **loadable writer-produced** snapshot, alter only a coordinate, and refresh integrity fields. NaN, positive infinity and negative infinity must each get the specific refusal with generation unchanged; zeros and ordinary finite data must reopen with the original contents. A mixed valid/invalid upsert batch must not partially land. Do not change the on-disk layout, checksum algorithm, distance functions, u8 codes, vendor code or global float semantics.

## Hard constraints

- No dependency or version change (no crate, npm package, action, tool or image pin); no tag or release; no wire-ID, handshake, codec-negotiation or on-disk-layout change beyond what the decision names. Where the work seems to need one, say so in the report and stop that part.
- Each oracle you write must fail when the behavior it pins is broken; a test that cannot fail is not delivered. Tests go in `tests/` folders per CLAUDE.md; no inline `#[cfg(test)] mod`.
- Where a test that already exists pins the OLD behavior (a characterization written earlier), turn it into the new oracle and say so; never delete a case or weaken an assertion silently.
- A test binary holds one `#[global_allocator]`: never add a second one.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `rustfmt --edition 2021 <file>` on every Rust file you changed; reading files. NO cargo of any kind (the orchestrator runs the gates for the crates you name), no npm, no test run. Re-read every changed file at the end for imports, privacy, unused items and module paths, because CI cannot show them early.

## Report (at most fifteen lines)

What changed (files, line counts); each CI oracle and what breaks it; deviations from the decision with evidence; the exact `rustfmt` and `check_layout.py` exit codes; the crates to gate; what is NOT done and why.

Crates to gate: shamir-vector.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
