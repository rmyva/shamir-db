Lane RV3 (READ-ONLY REVIEW, no file edits at all): independent zero-trust review of production lane B6 (shell + napi addon network legs numeric, typed id8 projection) as merged in this worktree (base numeric-cutover-int-2210).

Scope: PRODUCTION files of crates/client/shamir-client-node/** and the shell crate paths changed by the cutover (`git diff --stat origin/master...HEAD`, filter to shell / shamir-client-node / addon, skip tests).

Owner decision (binding): ONLY the compact numeric wire exists on the network; SDK/shell output and JS property names stay readable (shell prints names, never numbers to the user); hidden named byte round-trips are removed (decision Q4/Q5 still unanswered by the owner: do not judge the napi Buffer ABI, only report where a named round trip still exists). Hidden compatibility wrappers are temporary until lane C1: list them, do not call them defects.

Look for REAL defects only, file:line plus a concrete input and wrong outcome: (1) a network leg that still sends or accepts named bodies; (2) numeric-to-name projection errors (wrong id, id8 truncation, missing variants, unknown id handling) that show wrong or no data to the user; (3) napi async paths that drop errors or panic on a hostile reply; (4) shell commands whose output changed shape. Ignore style and compiler-provable things.

Output: numbered list (max 40 lines): severity P1/P2/P3, file:line, defect, scenario, narrow fix. Then "wrappers still present for C1:" list. Say plainly if nothing real. Never run cargo or tests.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
