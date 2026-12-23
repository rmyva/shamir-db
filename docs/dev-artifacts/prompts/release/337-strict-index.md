# 337 - STRICT-DECODERS-INDEX (task #2203, part c): persisted index metadata refuses trailing bytes and damaged-tag fallbacks

Strategy: one rush executor, own worktree and branch `strict-index-2203`, based on `fuzz-idxstate2-2171` (test-only lane; its red oracles are the acceptance tests). The orchestrator gates, commits, pushes to the fork and reads CI.

Owner decision 2026-12-08: decoders of persisted bytes must be STRICT: extra bytes after a decoded record, and a damaged CURRENT record silently reinterpreted through a legacy fallback, are refused with the crate's typed corruption error (the loader then follows its existing corruption path), never accepted.

Acceptance (`crates/index/shamir-index`; the lane recorded the sites: `ddl_op_log.rs` about line 141, `flags.rs` about 118-129 and 398, sorted loader `inner.rs` about 673-698 and `ddl.rs` about 80 and 560, `covering.rs` about 132):
1. All `red_hostile_*_trailing_bytes_accepted`, `red_hostile_covering_trailing_byte_accepted` and `red_trailing_refusal` oracles: strict decode, the oracles become plain tests.
2. `red_hostile_flags_dropping_damaged_current_tag_fallback_accepted`, `red_hostile_sorted_defs_damaged_state_tag_fallback_accepted`, `red_hostile_sorted_defs_covering_len_v1_fallback_drops_included`: a legacy fallback may only apply to bytes that are a VALID legacy encoding; a damaged current-format record must be refused, not reinterpreted. Read how each fallback is chosen and make the choice strict (the version or tag decides, never "current failed, try legacy"). Keep every valid legacy fixture loading (search the tests for legacy fixtures and keep them green).
3. `red_finding`: read it; fix it if it is the same class, else leave it red and explain.
4. Any other persisted-format decode in `shamir-index` with the same trailing-byte acceptance: strict plus one test each; list them.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
