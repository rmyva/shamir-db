# 345 - RESEARCH-OPEN-QUESTIONS (task #2204): decide the questions the owner delegated to research

Strategy: one rush `research` run, own worktree and branch `research-open-2204`, based on `master`. READ-ONLY: do not edit any repository file except the single report named below; do not build or run tests (CI only). The owner (2026-12-08) delegated these questions to research: answer each with ONE decision, the reason in at most five lines, and file:line evidence. Where the repository already records an owner ruling, follow it and cite it.

Context documents: `docs/dev-artifacts/design/` (owner rulings, e.g. `dec3-owner-rulings-2026-10-21.md`), the release plan under `docs/dev-artifacts/` (search `release-1`), task briefs in `docs/dev-artifacts/prompts/release/` (330 to 344 describe the current wave). The plan-correction report of 2026-12-04 is not in this branch; if you need it, it lives in the main checkout at `../../docs/dev-artifacts/reports/2026-12-04-plan-correction.md` (read-only).

Questions:
1. #2201 parallel logical dump (brief 334): continue now, or only after the import stack (#2052, branch `import-dirsync`) lands and a fresh 1 GiB measurement shows the import still needs it? Facts: the 1 GiB import already fits the 600 s budget on the measured revision; the export cursor is serial and its order non-canonical (`logical_export/reader.rs` about 25-27).
2. #2199 seed retention: start the source-side expiring retention hold now (needs protocol and durable-state changes, design in `docs/dev-artifacts/reports/2026-12-08-seed-retention-resume.md` on branch `mz-seed-2199`), or after release 0.1.0 with the limit documented?
3. #2196 get-or-create: is a Rust macro form of `on_conflict select` (in `shamir-query-builder-macros`) needed for 0.1.0, or does the builder method suffice?
4. Landing procedure: the evidence rule of the release plan says "mandatory = full tier of the PR in upstream on the exact SHA, `merge gate (required)` green". Confirm whether stacked branches (for example `dump-1gib-measure` -> `logical-import-speed` -> `import-dirsync`) should land as ONE upstream PR (the top of the stack) or one PR per layer, and whether a branch whose last full run is older than the current upstream master must be rebased and re-run before landing.
5. The remaining owner decisions listed in the release plan (O1, O3, O4, O5, O6, Q1, Q3, the home of the TS-id artifact, #2103 a/b/c, and the seven 0.1.0 release decisions: version and rc stage and platforms, client distribution, license tool and fuzz dependency, documentation language, freezing the epoch-1 on-disk format on bincode, scale limits after #2134, the 0.1.0 scope). For each: the decision, one-line reason, and whether it can wait until after 0.1.0.

Output: write `docs/dev-artifacts/reports/2026-12-08-research-open-questions.md` (at most 120 lines, numbered answers), and end with a fifteen-line summary in your final message. No other file changes.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
