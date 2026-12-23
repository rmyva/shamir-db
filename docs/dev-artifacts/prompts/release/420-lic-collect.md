# 420 - THIRD-PARTY-LICENSES collector, packaging and CI proof (task #2130)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `lic-collect-2210`, based on `origin/master` plus the research branch that carries the report. The orchestrator gates, commits and pushes. Nothing may be built or tested.

## What and why

Release archives, the Docker image and the Node binding tarball must carry the license texts of the dependencies they ship. A research lane studied the repository and wrote the decision and the exact lane scope: read `docs/dev-artifacts/reports/2026-12-10-third-party-licenses.md` IN FULL first (it is in your worktree). Implement section 3 of that report ("One execution lane — collector, packaging and CI proof") as written: the collector contract, the collector rules 1 to 5, the exact file scope table and the CI acceptance list. Section 4 (what the generated text must never contain) is a hard requirement. Deviate from the report only where the repository facts differ from what it says, and name each deviation and its evidence in your final report.

Acceptance (observable in CI, not locally): a script test of the collector on a fixture graph (the cases listed in "CI acceptance"), the finished archives and the final image contain `THIRD-PARTY-LICENSES` equal to the validated output, the packed Node binding tarball contains `package/THIRD-PARTY-LICENSES`, and removing a packaging step turns CI red.

## Hard constraints

- No dependency or version change: no new crate, npm package, GitHub Action version, tool pin or image pin changes. Python standard library only for the collector. If the Docker builder image has no `python3`, installing the system package in the builder stage is allowed (it is a builder package, not a project dependency); say so in the report. A tool such as `cargo-about` is NOT allowed.
- No tag, release, publish, image push, signing change, or change of any version number. The release workflow keeps its triggers and its `binary-*` upload contract; the packaging recipes move into a reusable read-only workflow that the existing tag workflow calls and that a pull-request workflow runs without publishing.
- Do not change either license-policy gate (`deny.toml`, `scripts/ci/gates/npm_licenses_check.py`).
- No generated mega-file in git; the output is produced in CI at pack time. `evidence.toml` holds only reviewed evidence for genuine omissions.
- No machine path, drive letter, user name or temp folder in any file you write, and the collector must never emit one.
- Workflow files: keep every existing action pin as it is; new steps use the same pinned actions already used in the repository, never a new action.
- CLAUDE.md layout rules for every new or changed source file: at most 1000 lines per file (the collector may be split into several modules under `packaging/licenses/`, one primary item per file), at most 7 direct entries per folder, imports at the top, terse comments.

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; `python -I -m py_compile <file>` for a syntax check of each Python file you write (it runs no project code); reading files. Nothing else: no cargo, no npm, no docker, no test run of any kind, no execution of the collector. Every `.github/workflows/*.yml` you touch must be re-read in full at the end for indentation, expression syntax and `needs:` names, because CI cannot show those early.

## Report (at most fifteen lines)

Files created and changed with line counts; each deviation from the research report with evidence; how each CI acceptance bullet is covered (file and step name); the exact `check_layout.py` and `py_compile` exit codes; anything NOT done and why.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
