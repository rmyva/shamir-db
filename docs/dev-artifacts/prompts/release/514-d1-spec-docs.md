Lane D1 (DOCS ONLY): update the protocol reference docs to the numeric-only wire, on this worktree (base numeric-cutover-int-2210).

Scope (edit ONLY these): docs/guide-docs/client-server-protocol-spec/*.md (not diagrams unless a diagram contradicts), and docs/guide-docs/** pages that show named wire bodies. NO code, NO tests, NO scripts, NO other docs, no checkpoints.

Facts to document (owner decisions, binding): the compact numeric wire is the ONLY wire; named request/reply bodies no longer exist; SDK consumers never see numbers (the SDK maps names to numbers via the dictionary: docs/guide-docs/client-server-protocol-spec/wire-dictionary.json and NUMERIC_WIRE_SEMANTICS.md are the source of truth, read them first); old bincode files are rejected (postcard families); health/ready text and Prometheus stay text; shell output stays readable. Questions Q1-Q7 (outer envelope headers, auth, observability, addon Buffer ABI, shell output, replication event metadata, local contracts) are still UNANSWERED by the owner: do not state decisions for them; where a page depends on them, write the CURRENT behaviour of this branch and mark it with the sentence "Status: subject to owner decision, see open questions." Read the production code to confirm each behaviour before writing it; never invent.

Query-construction rule of the repo: in docs, examples use the query builder, EXCEPT docs/guide-docs/client-server-protocol-spec/, which documents the wire itself and may show raw shapes.

Output: edited docs, then a report of at most 12 lines: pages changed, behaviours verified against which code, statements you could not verify. Also run `python -I scripts/ci/check_layout.py` and report its exit code.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
