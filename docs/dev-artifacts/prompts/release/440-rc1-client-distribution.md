# 440 - release client attachments: checksummed Rust bundle, TypeScript tarball, native Node tarball, clean-consumer checks (task #2131)

Strategy: ONE executor, do the work yourself (no sub-agents, wait on nothing). Own worktree and branch `rc1-client-dist-2210`, based on `origin/master` (the third-party license collector and its package workflow are on master). The orchestrator gates, commits and pushes. Nothing may be built or tested locally.

## What and why

The research decision is in `docs/dev-artifacts/reports/2026-12-10-open-questions.md`, section 6 (read it IN FULL, and `docs/dev-artifacts/design/dec3-owner-rulings-2026-10-21.md` lines 103 and 129-140): there is NO registry publication and no npm publish pipeline. A release carries checksummed attachments built from the same release source, and CI proves each one installs in a clean consumer outside the checkout:

| Client | Attachment | Clean-consumer check |
|---|---|---|
| Rust `shamir-client` | checksummed source/workspace bundle of the release, used as a path dependency with the bundle's workspace layout (never a lone `.crate`) | unpack outside the checkout, build a separate minimal consumer against that path using a public client/builder API; every internal dependency resolves inside the bundle |
| pure TypeScript `@shamir/client` | the built `.tgz` (generated JS and declarations for the root and browser exports; no Rust build for consumers) | install the tarball into an empty project, resolve and type-check both imports, run the Node entry against a fixture; a workspace alias or a source file must not satisfy the import |
| native Node `shamir-client` | the `.tgz` for the tested OS/CPU/ABI, starting with Windows x64 MSVC where a pack/require/typecheck job already exists (`.github/workflows/ci.yml` around the `node-binding` job) | require the package, load the real native binding, check the exported client and typed error, type-check a consumer outside the checkout (reuse `tests/e2e/packaging/consumer.ts`); a debug smoke is not a release-binary test |

## Deliver

1. Read how the server archives are built and verified today (`.github/workflows/package-artifacts.yml`, `.github/workflows/release.yml` around the server build and its packaging proof, `packaging/licenses/`), then add the client attachments and their clean-consumer checks as separate jobs ALONGSIDE (not inside) the server-only build. The pull-request run of the reusable package workflow must EXERCISE the new jobs (that is the CI proof), so keep them in the workflow that pull requests run and that `release.yml` calls, and widen its path filter only as far as the new jobs need.
2. Attachment names carry the release tag exactly like the server archives (`PACKAGE_TAG`), each with a `.sha256`; a verification step rejects a bundle whose filename, digest or recorded source revision disagrees with the release (a mislabeled bundle).
3. Scripts that do the work go into a small, tested-by-CI helper under `packaging/` or `scripts/ci/` (Python stdlib, run with `python -I`), not into long inline YAML; if you add a helper, add its unit test next to the existing helper tests and make sure the layout limits hold.
4. Document installation, targets and provenance for the three clients in `docs/guide-docs/COMPATIBILITY_POLICY.md` (English, short): which attachment to take, which targets are tested (only Windows x64 MSVC for the native Node tarball), that no registry package exists, how to verify the checksum.

## Hard constraints (owner rules)

- NO version change of any package or crate, NO change of `publish = false` or `private`, NO lockfile change, NO generated binding change, NO npm credential, NO registry publish, NO tag, NO release, NO upload of public release attachments: CI uploads only workflow artifacts. Every GitHub Action you use must already be pinned in this repository by its full commit SHA: reuse exactly those pins; a new action or a new pin is a dependency change, forbidden. No new npm or cargo dependency. If the work seems to need one, say so in the report and stop that part.
- The server archive contract and the third-party notice flow stay unchanged.
- No machine path, drive letter, user name or temp folder in any repository file.
- Layout: at most 1000 lines per source file (`.py`, `.sh`, `.ts`), at most 7 entries per folder (count yourself, untracked included).

## Allowed local checks (the only ones)

`python -I scripts/ci/check_layout.py`; reading files; `python -I -m py_compile <file>` is NOT allowed (it writes bytecode): read your Python carefully instead. NO cargo, no npm, no test run, no workflow dispatch. Re-read every workflow edit for YAML indentation, `needs:` names, step names and quoting, and every expression for the `${{ }}` syntax the neighbours use: nothing can validate it here.

## Report (at most fifteen lines)

What changed (files, line counts); the jobs and what each proves; how a mislabeled bundle is rejected; the exact `check_layout.py` exit code; the path-filter change; deviations with evidence; what is NOT done and why (for example native targets other than Windows x64); the owner-only steps that remain.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses, python unit tests of the CI helpers. A worker that ran a build or a test had its result rejected. Allowed locally, scoped to the crates you touched: `cargo check -p <crate> --all-targets`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt -p <crate>` and `cargo fmt -p <crate> -- --check`, `python -I scripts/ci/check_layout.py`. In THIS lane do NOT run any cargo command at all: the orchestrator runs every gate through the machine-wide cargo FIFO after you finish and sends you the findings. Every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

HARD RULES: NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files, in the worktree or anywhere else; NEVER write, create or delete anything outside the worktree. If a file must disappear, overwrite it with the corrected content or name it in the report. A Python or shell edit run in a background command can fail silently: verify each edit by reading the file afterwards.

At most 1000 lines per source file, at most 7 entries per folder (count the direct entries of every folder you touch yourself, untracked new files included), one primary item per `.rs` file, `mod.rs` re-exports only, no inline `#[cfg(test)] mod`, no local `use`, no new `#[allow]`, no visibility widening of an existing item. Queries in tests and code are built with the query builder, never hand-assembled JSON (serde round-trip tests of the wire shape are the documented exception). No machine path, drive letter, user name or temp folder in any repository file. Format single files with `rustfmt --edition 2021 <file>` after your LAST edit (TypeScript: keep the surrounding style; prettier is not run).

A RED ORACLE is a test named `red_*` with the doc comment `RED ORACLE (suspected production defect, kept red on purpose)`. When your production fix makes it pass, rename it to a plain descriptive name (drop `red_` and the RED ORACLE doc line, keep the assertion strict and unchanged in meaning). Never weaken an oracle to make it pass; if you conclude an oracle itself is wrong, keep it and explain with the code line.

## Report (fifteen lines at most)

What changed (files and lines), the tests and what each proves (renamed oracles named old -> new, any oracle still red and why), the real `rustfmt` and `check_layout.py` exit codes after your last edit, the crates the orchestrator must gate, and what is NOT done and why.
