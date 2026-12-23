# 418 - RESEARCH third-party license texts in release archives and the Docker image (task #2130)

Strategy: one research run, own worktree and branch `rs-licenses-2210`, based on `origin/master`. READ-ONLY except the report `docs/dev-artifacts/reports/2026-12-10-third-party-licenses.md`.

## Situation

Release archives and the container image must carry the license texts of the dependencies they ship (MIT, Apache-2.0, BSD and similar licenses require it). Today `deny.toml` checks license policy, but no step collects the texts. No tag or release is made by this task: only the pipeline preparation is in question.

## Questions

1. Inventory: which workflows and scripts build release archives and the Docker image (search `.github/workflows/`, `scripts/`, `Dockerfile*`, `docs/dev-artifacts/` for `release`), what each archive contains today, what license files the repository itself has, and where the dependency set is defined (`Cargo.lock`, the vendored `vendor/hnsw_rs`, npm packages of the TypeScript client and the Node binding).
2. Options for producing one `THIRD-PARTY-LICENSES` text for the Rust binary, the Node binding and the image, WITHOUT adding a project dependency: (a) a repository script that reads `cargo metadata --locked` and the license files from the registry sources of the locked crates, (b) `cargo deny` license output, (c) a CI-only tool such as `cargo-about` (a tool pin is a tool version: mark it "OWNER (dependency/version)" and keep it as an option only). Cost, determinism, handling of crates without license files, of dual licenses and of the vendored crate, size of the result.
3. Your recommendation with the exact scope of ONE execution lane: new/changed files, where the generated file is placed in each archive and in the image, how the npm side is covered, and the test oracle observable in CI (for example a script test that fails when a locked crate's license text is missing, and a workflow step asserting the file is present in the archive and in the image layer).
4. What the generated text must never contain (machine paths, temp folders).
5. What in this task needs the owner (a dependency or version only) and what does not.

## Answer

Verdict first (go / go with the lane below / hold), then sections 1 to 5 with file references; the report file holds the details.


## Rules (binding)

You are a READ-ONLY research lane. The only file you may create is the single report named in the brief, inside your own worktree; do not edit, move or delete any other file, here or anywhere else.

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo` of any kind, `npm`, `tsc`, `vitest`, test binaries, benches, WASM builds, e2e harnesses, or python unit tests of the CI helpers. Reading source, `git` read commands (`status`, `log`, `diff`, `show`, `cherry`, `rev-parse`, `cat-file`, `worktree list`, `branch`), `grep`/`ripgrep`, `gh` read commands (at most 40 calls in total, never a `--watch` or a loop; the API budget is limited) and `python -I` scripts that only read files are fine.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `commit` / `add` / `push`, or any git command that mutates the working tree, the index or a ref. NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files. Never write anything outside your worktree.

No dependency or version recommendation: a change of a dependency or a version is the owner's alone; where an answer would need one, say "OWNER (dependency/version)" and stop there. Every other open question is settled by you with ONE decision, the reason in at most five lines, and file:line evidence; do not hand questions back to the owner.

No machine path, drive letter, user name or temp folder in the report: paths relative to the repository root only.

## Answer

Write the full report to the file named in the brief (relative path, new file). Your final message is the answer in at most 40 lines: verdict first, then the numbered findings with file references, then the exact report path.
